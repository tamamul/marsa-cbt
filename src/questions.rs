use crate::{guru::{owns_question, staff, subjects}, session, token, CsrfForm, Res};
use askama::Template;
use axum::{
    extract::{DefaultBodyLimit, Form, Multipart, Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse, Redirect},
    routing::{get, post},
    Router,
};
use sqlx::SqlitePool;
use std::collections::HashMap;

#[derive(sqlx::FromRow, Default)]
struct Question {
    id: i64, body: String, image_path: Option<String>,
    option_a: String, option_b: String, option_c: String, option_d: String, option_e: String,
    answer_key: String, weight: f64,
    image_a: Option<String>, image_b: Option<String>, image_c: Option<String>, image_d: Option<String>,
    subject_id: Option<i64>,
}

#[derive(Template)]
#[template(path = "questions.html")]
struct Page { csrf: String, message: &'static str, item: Question, rows: Vec<Question>,
    subjects: Vec<(i64, String, bool)>, q: String, mapel: i64, hal: i64, ada_lagi: bool }

#[derive(serde::Deserialize, Default)]
struct Filter { #[serde(default)] q: String, #[serde(default)] mapel: String, #[serde(default)] hal: i64 }

pub fn routes() -> Router<SqlitePool> {
    Router::new()
        .route("/admin/soal", get(list).post(create))
        .route("/admin/soal/:id", get(edit).post(update))
        .route("/admin/soal/:id/hapus", post(delete))
        .route("/gambar/:name", get(image))
        .layer(DefaultBodyLimit::max(11 * 1024 * 1024))
}

fn dir() -> String { std::env::var("UPLOAD_DIR").unwrap_or_else(|_| "/data/uploads".into()) }

/// Jenis file ditentukan dari isinya, bukan dari nama yang dikirim browser.
fn image_ext(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") { Some("png") }
    else if b.starts_with(&[0xFF, 0xD8, 0xFF]) { Some("jpg") }
    else if b.len() > 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" { Some("webp") }
    else { None }
}

fn blank() -> Question { Question { weight: 1.0, answer_key: "A".into(), ..Default::default() } }

async fn page(db: &SqlitePool, csrf: String, guru: i64, item: Question, message: &'static str, f: Filter) -> Res {
    let (mapel, hal) = (f.mapel.parse().unwrap_or(0i64), f.hal.clamp(0, 100_000));
    // Ambil 51 untuk tahu apakah masih ada halaman berikutnya.
    let mut rows: Vec<Question> = sqlx::query_as(
        "SELECT * FROM questions WHERE (?1 = 0 OR subject_id IN (SELECT subject_id FROM teacher_subjects WHERE user_id = ?1))
         AND (?2 = 0 OR subject_id = ?2) AND instr(lower(body), lower(?3)) > 0 ORDER BY id DESC LIMIT 51 OFFSET ?4")
        .bind(guru).bind(mapel).bind(&f.q).bind(hal * 50).fetch_all(db).await?;
    let ada_lagi = rows.len() > 50;
    rows.truncate(50);
    let chosen = item.subject_id.unwrap_or(mapel);
    let subjects = subjects(db, guru).await?.into_iter().map(|(id, n)| (id, n, id == chosen)).collect();
    Ok(Html(Page { csrf, message, item, rows, subjects, q: f.q, mapel, hal, ada_lagi }.render()?).into_response())
}
async fn find(db: &SqlitePool, id: i64) -> Result<Option<Question>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM questions WHERE id = ?").bind(id).fetch_optional(db).await
}

async fn list(State(db): State<SqlitePool>, h: HeaderMap, Query(f): Query<Filter>) -> Res {
    let s = match staff(&db, &h).await? { Ok(s) => s, Err(r) => return Ok(r) };
    page(&db, s.csrf, s.guru, blank(), "", f).await
}
async fn edit(State(db): State<SqlitePool>, h: HeaderMap, Path(id): Path<i64>) -> Res {
    let s = match staff(&db, &h).await? { Ok(s) => s, Err(r) => return Ok(r) };
    if !owns_question(&db, s.guru, id).await? { return Ok(StatusCode::FORBIDDEN.into_response()); }
    let Some(item) = find(&db, id).await? else { return Ok(StatusCode::NOT_FOUND.into_response()) };
    page(&db, s.csrf, s.guru, item, "", Filter::default()).await
}
async fn create(State(db): State<SqlitePool>, h: HeaderMap, m: Multipart) -> Res { save(db, h, 0, m).await }
async fn update(State(db): State<SqlitePool>, h: HeaderMap, Path(id): Path<i64>, m: Multipart) -> Res {
    save(db, h, id, m).await
}

async fn save(db: SqlitePool, h: HeaderMap, id: i64, mut m: Multipart) -> Res {
    let crate::guru::Staff { csrf, guru } = match staff(&db, &h).await? { Ok(s) => s, Err(r) => return Ok(r) };
    if id != 0 && !owns_question(&db, guru, id).await? { return Ok(StatusCode::FORBIDDEN.into_response()); }
    let mut f: HashMap<String, String> = HashMap::new();
    let mut uploads: HashMap<String, Vec<u8>> = HashMap::new();
    while let Some(field) = m.next_field().await? {
        let name = field.name().unwrap_or_default().to_string();
        if name.starts_with("image") { uploads.insert(name, field.bytes().await?.to_vec()); }
        else { f.insert(name, field.text().await?); }
    }
    if f.get("csrf") != Some(&csrf) { return Ok(StatusCode::FORBIDDEN.into_response()); }

    let old = if id == 0 { blank() } else {
        let Some(q) = find(&db, id).await? else { return Ok(StatusCode::NOT_FOUND.into_response()) };
        q
    };
    let mut text = |k: &str| f.remove(k).unwrap_or_default().trim().to_string();
    let mut q = Question {
        id,
        body: text("body"),
        option_a: text("option_a"), option_b: text("option_b"), option_c: text("option_c"),
        option_d: text("option_d"), option_e: String::new(),
        answer_key: text("answer_key"),
        weight: text("weight").parse().unwrap_or(0.0),
        image_path: old.image_path.clone(), image_a: old.image_a.clone(), image_b: old.image_b.clone(),
        image_c: old.image_c.clone(), image_d: old.image_d.clone(),
        subject_id: text("subject").parse().ok(),
    };
    let allowed = subjects(&db, guru).await?;
    if !q.subject_id.is_some_and(|m| allowed.iter().any(|(i, _)| *i == m)) {
        return page(&db, csrf, guru, blank(), "Belum disimpan. Pilih mapel.", Filter::default()).await;
    }
    let mut new_files = Vec::new();
    for (key, slot) in [("image", &mut q.image_path), ("image_a", &mut q.image_a), ("image_b", &mut q.image_b),
                        ("image_c", &mut q.image_c), ("image_d", &mut q.image_d)] {
        if text(&format!("remove_{key}")) == "1" { *slot = None; }
        let Some(data) = uploads.remove(key).filter(|d| !d.is_empty()) else { continue };
        let Some(ext) = image_ext(&data).filter(|_| data.len() <= 2 * 1024 * 1024) else {
            return page(&db, csrf, guru, blank(), "Gambar harus PNG, JPG, atau WEBP, maksimal 2 MB. Soal belum disimpan.", Filter::default()).await;
        };
        let name = format!("{}.{ext}", token());
        *slot = Some(name.clone());
        new_files.push((name, data));
    }
    if !valid(&q) {
        return page(&db, csrf, guru, blank(), "Belum disimpan. Isi pertanyaan, tiap pilihan (teks atau gambar), dan bobot 0,1 sampai 100.", Filter::default()).await;
    }
    tokio::fs::create_dir_all(dir()).await?;
    for (name, data) in &new_files { tokio::fs::write(format!("{}/{name}", dir()), data).await?; }
    write(&db, &q).await?;
    let kept = files(&q);
    remove(files(&old).into_iter().filter(|o| !kept.contains(o)).collect()).await;
    Ok(Redirect::to("/admin/soal").into_response())
}

fn files(q: &Question) -> Vec<String> {
    [&q.image_path, &q.image_a, &q.image_b, &q.image_c, &q.image_d].into_iter().flatten().cloned().collect()
}
async fn remove(names: Vec<String>) {
    for name in names { let _ = tokio::fs::remove_file(format!("{}/{name}", dir())).await; }
}

fn valid(q: &Question) -> bool {
    !q.body.is_empty() && q.body.len() <= 5000
        && [(&q.option_a, &q.image_a), (&q.option_b, &q.image_b), (&q.option_c, &q.image_c), (&q.option_d, &q.image_d)]
            .iter().all(|(t, i)| (!t.is_empty() || i.is_some()) && t.len() <= 5000)
        && ["A", "B", "C", "D"].contains(&q.answer_key.as_str())
        && (0.1..=100.0).contains(&q.weight)
}

async fn write(db: &SqlitePool, q: &Question) -> Result<(), sqlx::Error> {
    let sql = if q.id == 0 {
        "INSERT INTO questions (body,image_path,option_a,option_b,option_c,option_d,option_e,answer_key,weight,image_a,image_b,image_c,image_d,subject_id) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?)"
    } else {
        "UPDATE questions SET body=?,image_path=?,option_a=?,option_b=?,option_c=?,option_d=?,option_e=?,answer_key=?,weight=?,image_a=?,image_b=?,image_c=?,image_d=?,subject_id=? WHERE id=?"
    };
    let mut query = sqlx::query(sql).bind(&q.body).bind(&q.image_path)
        .bind(&q.option_a).bind(&q.option_b).bind(&q.option_c).bind(&q.option_d).bind(&q.option_e)
        .bind(&q.answer_key).bind(q.weight)
        .bind(&q.image_a).bind(&q.image_b).bind(&q.image_c).bind(&q.image_d).bind(q.subject_id);
    if q.id != 0 { query = query.bind(q.id); }
    query.execute(db).await.map(|_| ())
}

async fn delete(State(db): State<SqlitePool>, h: HeaderMap, Path(id): Path<i64>, Form(f): Form<CsrfForm>) -> Res {
    let crate::guru::Staff { csrf, guru } = match staff(&db, &h).await? { Ok(s) => s, Err(r) => return Ok(r) };
    if csrf != f.csrf || !owns_question(&db, guru, id).await? { return Ok(StatusCode::FORBIDDEN.into_response()); }
    let used: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM exam_questions WHERE question_id = ?")
        .bind(id).fetch_one(&db).await?;
    if used > 0 { return page(&db, csrf, guru, blank(), "Soal dipakai dalam ujian sehingga tidak bisa dihapus.", Filter::default()).await; }
    let old = find(&db, id).await?.map(|q| files(&q)).unwrap_or_default();
    sqlx::query("DELETE FROM questions WHERE id = ?").bind(id).execute(&db).await?;
    remove(old).await;
    Ok(Redirect::to("/admin/soal").into_response())
}

/// Admin, atau siswa yang sedang mengerjakan ujian berisi soal tersebut.
async fn image(State(db): State<SqlitePool>, h: HeaderMap, Path(name): Path<String>) -> Res {
    let allowed = match session(&db, &h).await? {
        Some((_, role, _)) if role == "admin" => true,
        Some((user, role, _)) if role == "guru" => sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM questions q JOIN teacher_subjects t ON t.subject_id = q.subject_id
             WHERE t.user_id = ? AND ? IN (q.image_path, q.image_a, q.image_b, q.image_c, q.image_d))")
            .bind(user).bind(&name).fetch_one(&db).await?,
        Some((user, _, _)) => sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM students s JOIN exam_attempts a ON a.student_id = s.id AND a.finished_at IS NULL
             JOIN exam_questions e ON e.exam_id = a.exam_id JOIN questions q ON q.id = e.question_id
             WHERE s.user_id = ? AND ? IN (q.image_path, q.image_a, q.image_b, q.image_c, q.image_d)").bind(user).bind(&name).fetch_one(&db).await? > 0,
        None => false,
    };
    if !allowed { return Ok(StatusCode::FORBIDDEN.into_response()); }
    send_image(&db, &name).await
}

/// Pemanggil wajib sudah memeriksa hak akses.
pub(crate) async fn send_image(db: &SqlitePool, name: &str) -> Res {
    let known: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM questions q WHERE ? IN (q.image_path, q.image_a, q.image_b, q.image_c, q.image_d)")
        .bind(name).fetch_one(db).await?;
    if known == 0 { return Ok(StatusCode::NOT_FOUND.into_response()); }
    let kind = match name.rsplit('.').next() { Some("png") => "image/png", Some("webp") => "image/webp", _ => "image/jpeg" };
    let bytes = tokio::fs::read(format!("{}/{name}", dir())).await?;
    Ok(([(header::CONTENT_TYPE, kind), (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::CACHE_CONTROL, "private, max-age=3600")], bytes).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn crud_soal() {
        let db = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1)
            .connect("sqlite::memory:").await.unwrap();
        sqlx::migrate!().run(&db).await.unwrap();
        let s = || "x".to_string();
        let mut q = Question { body: s(), option_a: s(), option_b: s(), option_c: s(), option_d: s(), option_e: s(), ..blank() };
        assert!(valid(&q));
        write(&db, &q).await.unwrap();
        q.id = 1;
        q.answer_key = "C".into();
        write(&db, &q).await.unwrap();
        assert_eq!(find(&db, 1).await.unwrap().unwrap().answer_key, "C");
        q.weight = 0.0;
        assert!(!valid(&q));
        assert_eq!(image_ext(b"bukan gambar"), None);
    }
}
