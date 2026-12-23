use crate::{guru::{exam_scope, owns_exam, owns_question, staff, subjects, Staff}, CsrfForm, Res};
use askama::Template;
use axum::{
    extract::{Form, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Redirect},
    routing::{get, post},
    Router,
};
use sqlx::SqlitePool;

#[derive(sqlx::FromRow, Default)]
struct Exam { id: i64, name: String, duration_minutes: i64, starts: String, ends: String, is_active: i64, token: String, classes: String, acak: bool }
#[derive(sqlx::FromRow)]
struct Pick { id: i64, body: String, selected: bool }

#[derive(Template)]
#[template(path = "exams.html")]
struct Page { csrf: String, message: &'static str, item: Exam, picks: Vec<Pick>, rows: Vec<Exam>,
    subjects: Vec<(i64, String, bool)> }

#[derive(serde::Deserialize)]
struct Filter { #[serde(default)] mapel: String }

// Disimpan sebagai epoch UTC, ditampilkan dalam WIB (UTC+7).
const SELECT: &str = "SELECT id, name, duration_minutes, is_active,
    strftime('%Y-%m-%dT%H:%M', starts_at, 'unixepoch', '+7 hours') AS starts,
    strftime('%Y-%m-%dT%H:%M', ends_at, 'unixepoch', '+7 hours') AS ends,
    COALESCE((SELECT token FROM exam_tokens t WHERE t.exam_id = exams.id), '') AS token,
    COALESCE((SELECT group_concat(class, ', ') FROM exam_classes c WHERE c.exam_id = exams.id), '') AS classes,
    EXISTS(SELECT 1 FROM exam_shuffle x WHERE x.exam_id = exams.id) AS acak
    FROM exams";

pub fn routes() -> Router<SqlitePool> {
    Router::new()
        .route("/admin/ujian", get(list).post(create))
        .route("/admin/ujian/:id", get(edit).post(update))
        .route("/admin/ujian/:id/hapus", post(delete))
}

/// 6 karakter tanpa huruf/angka yang mirip (0/O, 1/I).
fn new_exam_token() -> String {
    const SET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    rand::random::<[u8; 6]>().iter().map(|b| SET[*b as usize % SET.len()] as char).collect()
}

async fn page(db: &SqlitePool, csrf: String, guru: i64, item: Exam, chosen: Option<Vec<i64>>, message: &'static str, mapel: i64) -> Res {
    let selected = match chosen {
        Some(ids) => ids,
        None => sqlx::query_scalar("SELECT question_id FROM exam_questions WHERE exam_id = ?").bind(item.id).fetch_all(db).await?,
    };
    // Hanya soal terpilih dan soal mapel yang dipilih, agar halaman tetap ringan.
    let list = selected.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",");
    let sql = format!(
        "SELECT q.id, q.body, q.id IN ({list}) AS selected FROM questions q
         WHERE (q.id IN ({list}) OR q.subject_id = ?1)
           AND (?2 = 0 OR q.subject_id IN (SELECT subject_id FROM teacher_subjects WHERE user_id = ?2))
         ORDER BY q.id");
    let picks = sqlx::query_as(&sql).bind(mapel).bind(guru).fetch_all(db).await?;
    let rows = sqlx::query_as(&format!("{SELECT} WHERE {} ORDER BY starts_at DESC", exam_scope("exams", guru)))
        .fetch_all(db).await?;
    let subjects = subjects(db, guru).await?.into_iter().map(|(id, n)| (id, n, id == mapel)).collect();
    Ok(Html(Page { csrf, message, item, picks, rows, subjects }.render()?).into_response())
}

async fn list(State(db): State<SqlitePool>, h: HeaderMap, Query(f): Query<Filter>) -> Res {
    let Staff { csrf, guru } = match staff(&db, &h).await? { Ok(s) => s, Err(r) => return Ok(r) };
    let item = Exam { duration_minutes: 60, ..Default::default() };
    page(&db, csrf, guru, item, None, "", f.mapel.parse().unwrap_or(0)).await
}
async fn edit(State(db): State<SqlitePool>, h: HeaderMap, Path(id): Path<i64>, Query(f): Query<Filter>) -> Res {
    let Staff { csrf, guru } = match staff(&db, &h).await? { Ok(s) => s, Err(r) => return Ok(r) };
    if !owns_exam(&db, guru, id).await? { return Ok(StatusCode::FORBIDDEN.into_response()); }
    let item: Option<Exam> = sqlx::query_as(&format!("{SELECT} WHERE id = ?")).bind(id).fetch_optional(&db).await?;
    let Some(item) = item else { return Ok(StatusCode::NOT_FOUND.into_response()) };
    page(&db, csrf, guru, item, None, "", f.mapel.parse().unwrap_or(0)).await
}
type Fields = Form<Vec<(String, String)>>;
async fn create(State(db): State<SqlitePool>, h: HeaderMap, f: Fields) -> Res { save(db, h, 0, f.0).await }
async fn update(State(db): State<SqlitePool>, h: HeaderMap, Path(id): Path<i64>, f: Fields) -> Res {
    if id <= 0 { return Ok(StatusCode::NOT_FOUND.into_response()); }
    save(db, h, id, f.0).await
}

async fn save(db: SqlitePool, h: HeaderMap, id: i64, f: Vec<(String, String)>) -> Res {
    let Staff { csrf, guru } = match staff(&db, &h).await? { Ok(s) => s, Err(r) => return Ok(r) };
    if id != 0 && !owns_exam(&db, guru, id).await? { return Ok(StatusCode::FORBIDDEN.into_response()); }
    let get = |k: &str| f.iter().find(|(n, _)| n == k).map(|(_, v)| v.trim().to_string()).unwrap_or_default();
    if get("csrf") != csrf { return Ok(StatusCode::FORBIDDEN.into_response()); }
    let item = Exam {
        id,
        name: get("name"),
        duration_minutes: get("duration").parse().unwrap_or(0),
        starts: get("starts"),
        ends: get("ends"),
        is_active: i64::from(get("active") == "1"),
        token: match get("token").to_uppercase().as_str() {
            "AUTO" => new_exam_token(),
            t => t.chars().take(12).collect(),
        },
        classes: get("classes"),
        acak: get("acak") == "1",
    };
    let mut ids: Vec<i64> = f.iter().filter(|(n, _)| n == "question").filter_map(|(_, v)| v.parse().ok()).collect();
    ids.sort_unstable();
    ids.dedup();
    for q in &ids {
        if !owns_question(&db, guru, *q).await? { return Ok(StatusCode::FORBIDDEN.into_response()); }
    }
    let (start, end): (Option<i64>, Option<i64>) =
        sqlx::query_as("SELECT unixepoch(?, '-7 hours'), unixepoch(?, '-7 hours')")
            .bind(&item.starts).bind(&item.ends).fetch_one(&db).await?;
    let (Some(start), Some(end)) = (start, end) else {
        return page(&db, csrf, guru, item, Some(ids), "Tanggal mulai atau selesai tidak valid.", 0).await;
    };
    if item.name.is_empty() || item.name.chars().count() > 100 || !(1..=600).contains(&item.duration_minutes)
        || end <= start || ids.is_empty()
    {
        return page(&db, csrf, guru, item, Some(ids), "Isi nama, durasi 1-600 menit, pilih minimal satu soal, dan pastikan waktu selesai setelah mulai.", 0).await;
    }

    let mut tx = db.begin().await?;
    let exam_id = if id == 0 {
        sqlx::query("INSERT INTO exams (name, duration_minutes, starts_at, ends_at, is_active) VALUES (?,?,?,?,?)")
            .bind(&item.name).bind(item.duration_minutes).bind(start).bind(end).bind(item.is_active)
            .execute(&mut *tx).await?.last_insert_rowid()
    } else {
        let done = sqlx::query("UPDATE exams SET name=?, duration_minutes=?, starts_at=?, ends_at=?, is_active=? WHERE id=?")
            .bind(&item.name).bind(item.duration_minutes).bind(start).bind(end).bind(item.is_active).bind(id)
            .execute(&mut *tx).await?;
        if done.rows_affected() == 0 { return Ok(StatusCode::NOT_FOUND.into_response()); }
        id
    };
    let old: Vec<i64> = sqlx::query_scalar("SELECT question_id FROM exam_questions WHERE exam_id = ? ORDER BY question_id")
        .bind(exam_id).fetch_all(&mut *tx).await?;
    if old != ids {
        let attempts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM exam_attempts WHERE exam_id = ?")
            .bind(exam_id).fetch_one(&mut *tx).await?;
        if attempts > 0 {
            tx.rollback().await?;
            return page(&db, csrf, guru, item, None, "Sudah ada peserta, daftar soal tidak bisa diubah.", 0).await;
        }
        sqlx::query("DELETE FROM exam_questions WHERE exam_id = ?").bind(exam_id).execute(&mut *tx).await?;
        for (position, question) in ids.iter().enumerate() {
            sqlx::query("INSERT INTO exam_questions VALUES (?,?,?)")
                .bind(exam_id).bind(question).bind(position as i64 + 1).execute(&mut *tx).await?;
        }
    }
    sqlx::query("DELETE FROM exam_tokens WHERE exam_id = ?").bind(exam_id).execute(&mut *tx).await?;
    if !item.token.is_empty() {
        sqlx::query("INSERT INTO exam_tokens VALUES (?,?)").bind(exam_id).bind(&item.token).execute(&mut *tx).await?;
    }
    sqlx::query("DELETE FROM exam_classes WHERE exam_id = ?").bind(exam_id).execute(&mut *tx).await?;
    for class in item.classes.split(',').map(str::trim).filter(|c| !c.is_empty()) {
        sqlx::query("INSERT OR IGNORE INTO exam_classes VALUES (?,?)").bind(exam_id).bind(class).execute(&mut *tx).await?;
    }
    sqlx::query("DELETE FROM exam_shuffle WHERE exam_id = ?").bind(exam_id).execute(&mut *tx).await?;
    if item.acak {
        sqlx::query("INSERT INTO exam_shuffle VALUES (?)").bind(exam_id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(Redirect::to("/admin/ujian").into_response())
}

async fn delete(State(db): State<SqlitePool>, h: HeaderMap, Path(id): Path<i64>, Form(f): Form<CsrfForm>) -> Res {
    let Staff { csrf, guru } = match staff(&db, &h).await? { Ok(s) => s, Err(r) => return Ok(r) };
    if csrf != f.csrf || !owns_exam(&db, guru, id).await? { return Ok(StatusCode::FORBIDDEN.into_response()); }
    let attempts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM exam_attempts WHERE exam_id = ?")
        .bind(id).fetch_one(&db).await?;
    if attempts > 0 {
        return page(&db, csrf, guru, Exam::default(), None, "Ujian sudah punya peserta. Nonaktifkan saja.", 0).await;
    }
    sqlx::query("DELETE FROM exams WHERE id = ?").bind(id).execute(&db).await?;
    Ok(Redirect::to("/admin/ujian").into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pembuatan_ujian() {
        let db = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1)
            .connect("sqlite::memory:").await.unwrap();
        sqlx::migrate!().run(&db).await.unwrap();
        for sql in [
            "INSERT INTO users VALUES (1, 'a', 'x', 'admin')",
            "INSERT INTO sessions VALUES ('t', 1, 'c', unixepoch() + 60)",
            "INSERT INTO questions (id,body,image_path,option_a,option_b,option_c,option_d,option_e,answer_key,weight) VALUES (1,'s',NULL,'a','b','c','d','','A',1)",
        ] { sqlx::query(sql).execute(&db).await.unwrap(); }
        let mut h = HeaderMap::new();
        h.insert("cookie", "session=t".parse().unwrap());
        let form = |end: &str| [("csrf", "c"), ("name", "UAS"), ("duration", "60"), ("question", "1"),
            ("starts", "2027-01-01T08:00"), ("ends", end)]
            .map(|(k, v)| (k.to_string(), v.to_string())).to_vec();
        assert!(save(db.clone(), h.clone(), 0, form("2027-01-01T07:00")).await.is_ok());
        assert!(save(db.clone(), h, 0, form("2027-01-01T10:00")).await.is_ok());
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM exam_questions").fetch_one(&db).await.unwrap();
        assert_eq!(n, 1);
    }
}
