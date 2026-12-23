use crate::{guru::{exam_scope, staff, subjects}, hash, AppError, Res};
use askama::Template;
use axum::{
    extract::{DefaultBodyLimit, Multipart, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse},
    routing::{get, post},
    Router,
};
use sqlx::SqlitePool;
use std::collections::HashMap;

#[derive(sqlx::FromRow)]
struct Row { name: String, class: String, status: String, answered: i64, violations: i64 }
#[derive(Template)]
#[template(path = "monitor.html")]
struct Monitor { exams: Vec<(i64, String, bool)>, classes: Vec<(String, bool)>, statuses: Vec<(&'static str, bool)>, belum: usize, sedang: usize, selesai: usize, rows: Vec<Row> }
#[derive(Template)]
#[template(path = "import.html")]
struct Import { csrf: String, message: String, admin: bool, subjects: Vec<(i64, String)> }

pub fn routes() -> Router<SqlitePool> {
    Router::new()
        .route("/admin/monitor", get(monitor))
        .route("/admin/impor", get(form))
        .route("/admin/impor/:jenis", post(upload))
        .layer(DefaultBodyLimit::max(2 * 1024 * 1024))
}

async fn monitor(State(db): State<SqlitePool>, h: HeaderMap, Query(p): Query<HashMap<String, String>>) -> Res {
    let guru = match staff(&db, &h).await? { Ok(s) => s.guru, Err(r) => return Ok(r) };
    let get = |k: &str| p.get(k).cloned().unwrap_or_default();
    let (kelas, status) = (get("kelas"), get("status"));
    let list: Vec<(i64, String)> = sqlx::query_as(&format!("SELECT id, name FROM exams e WHERE {} ORDER BY starts_at DESC", exam_scope("e", guru))).fetch_all(&db).await?;
    // Hanya ujian yang ada di daftar, agar guru tidak bisa mengintip lewat URL.
    let exam = get("ujian").parse().ok().filter(|id| list.iter().any(|e| e.0 == *id))
        .unwrap_or_else(|| list.first().map_or(0, |e| e.0));
    let mut rows: Vec<Row> = sqlx::query_as(
        "SELECT s.name, s.class,
            CASE WHEN a.id IS NULL THEN 'Belum' WHEN a.finished_at IS NULL THEN 'Sedang' ELSE 'Selesai' END AS status,
            (SELECT COUNT(*) FROM student_answers x WHERE x.attempt_id = a.id) AS answered,
            (SELECT COUNT(*) FROM violations v WHERE v.attempt_id = a.id) AS violations
         FROM students s LEFT JOIN exam_attempts a ON a.student_id = s.id AND a.exam_id = ?
         WHERE ? <> 0 AND (? = '' OR s.class = ?)
           AND (NOT EXISTS(SELECT 1 FROM exam_classes c WHERE c.exam_id = ?)
                OR s.class COLLATE NOCASE IN (SELECT class FROM exam_classes WHERE exam_id = ?))
         ORDER BY s.class, s.name")
        .bind(exam).bind(exam).bind(&kelas).bind(&kelas).bind(exam).bind(exam).fetch_all(&db).await?;
    let count = |v: &str| rows.iter().filter(|r| r.status == v).count();
    let (belum, sedang, selesai) = (count("Belum"), count("Sedang"), count("Selesai"));
    if !status.is_empty() { rows.retain(|r| r.status == status); }
    let all: Vec<String> = sqlx::query_scalar("SELECT DISTINCT class FROM students ORDER BY class").fetch_all(&db).await?;
    let page = Monitor {
        exams: list.into_iter().map(|(id, name)| (id, name, id == exam)).collect(),
        classes: all.into_iter().map(|c| { let on = c == kelas; (c, on) }).collect(),
        statuses: ["Belum", "Sedang", "Selesai"].map(|s| (s, s == status)).to_vec(),
        belum, sedang, selesai, rows,
    };
    Ok(Html(page.render()?).into_response())
}

async fn import_page(db: &SqlitePool, csrf: String, guru: i64, message: String) -> Res {
    let page = Import { csrf, message, admin: guru == 0, subjects: subjects(db, guru).await? };
    Ok(Html(page.render()?).into_response())
}

async fn form(State(db): State<SqlitePool>, h: HeaderMap) -> Res {
    let s = match staff(&db, &h).await? { Ok(s) => s, Err(r) => return Ok(r) };
    import_page(&db, s.csrf, s.guru, String::new()).await
}

async fn upload(State(db): State<SqlitePool>, h: HeaderMap, Path(kind): Path<String>, mut m: Multipart) -> Res {
    let crate::guru::Staff { csrf, guru } = match staff(&db, &h).await? { Ok(s) => s, Err(r) => return Ok(r) };
    if guru != 0 && kind != "soal" { return Ok(StatusCode::FORBIDDEN.into_response()); }
    let mut subject = 0i64;
    let (mut sent, mut data) = (String::new(), Vec::new());
    while let Some(field) = m.next_field().await? {
        match field.name() {
            Some("csrf") => sent = field.text().await?,
            Some("file") => data = field.bytes().await?.to_vec(),
            Some("mapel") => subject = field.text().await?.parse().unwrap_or(0),
            _ => {}
        }
    }
    if sent != csrf { return Ok(StatusCode::FORBIDDEN.into_response()); }
    if kind == "soal" && !subjects(&db, guru).await?.iter().any(|(id, _)| *id == subject) {
        return import_page(&db, csrf, guru, "Pilih mapel untuk soal yang diimpor.".into()).await;
    }
    let message = match parse(&data) {
        Ok(rows) if rows.is_empty() || rows.len() > 1000 => "File harus berisi 1 sampai 1000 baris data.".into(),
        Ok(rows) => match import(&db, &kind, rows, subject).await? {
            Ok(n) => format!("{n} data berhasil diimpor."),
            Err(line) => format!("Gagal di baris {line}: periksa isian atau data ganda. Tidak ada yang disimpan."),
        },
        Err(_) => "File tidak terbaca. Pastikan formatnya CSV UTF-8 dan jumlah kolom sama.".into(),
    };
    import_page(&db, csrf, guru, message).await
}

fn parse(data: &[u8]) -> Result<Vec<Vec<String>>, csv::Error> {
    let data = data.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(data);
    let first = data.split(|b| *b == b'\n').next().unwrap_or_default();
    let delimiter = if first.contains(&b';') { b';' } else { b',' };
    csv::ReaderBuilder::new().delimiter(delimiter).from_reader(data).records()
        .map(|r| r.map(|r| r.iter().map(|v| v.trim().to_string()).collect()))
        .collect()
}

/// Ok(jumlah) atau Err(nomor baris bermasalah). Semua disimpan dalam satu transaksi.
async fn import(db: &SqlitePool, kind: &str, rows: Vec<Vec<String>>, subject: i64) -> Result<Result<usize, usize>, AppError> {
    let students = kind == "siswa";
    for (i, r) in rows.iter().enumerate() {
        let ok = if students {
            r.len() == 5 && r.iter().all(|v| !v.is_empty() && v.len() <= 128) && r[3].len() >= 3
                && !r[3].contains(char::is_whitespace) && r[4].len() >= 8
        } else {
            r.len() == 7 && r[..5].iter().all(|v| !v.is_empty() && v.len() <= 5000)
                && ["A", "B", "C", "D"].contains(&r[5].to_uppercase().as_str())
                && r[6].replace(',', ".").parse::<f64>().is_ok_and(|w| (0.1..=100.0).contains(&w))
        };
        if !ok { return Ok(Err(i + 2)); }
    }
    // Hash dikerjakan sebelum transaksi agar database tidak terkunci lama.
    let mut hashes = Vec::new();
    if students {
        let passwords: Vec<String> = rows.iter().map(|r| r[4].clone()).collect();
        hashes = tokio::task::spawn_blocking(move || passwords.iter().map(|p| hash(p)).collect::<Result<Vec<_>, _>>())
            .await?.map_err(AppError)?;
    }
    let mut tx = db.begin().await?;
    for (i, r) in rows.iter().enumerate() {
        if students {
            let user = sqlx::query("INSERT INTO users (username, password_hash, role) VALUES (?, ?, 'siswa')")
                .bind(&r[3]).bind(&hashes[i]).execute(&mut *tx).await;
            let Ok(user) = user else { return Ok(Err(i + 2)) };
            let saved = sqlx::query("INSERT INTO students (user_id, nis, name, class) VALUES (?, ?, ?, ?)")
                .bind(user.last_insert_rowid()).bind(&r[0]).bind(&r[1]).bind(&r[2]).execute(&mut *tx).await;
            if saved.is_err() { return Ok(Err(i + 2)); }
        } else {
            sqlx::query("INSERT INTO questions (body,option_a,option_b,option_c,option_d,option_e,answer_key,weight,subject_id) VALUES (?,?,?,?,?,'',?,?,?)")
                .bind(&r[0]).bind(&r[1]).bind(&r[2]).bind(&r[3]).bind(&r[4])
                .bind(r[5].to_uppercase()).bind(r[6].replace(',', ".").parse::<f64>().unwrap_or(1.0)).bind(subject)
                .execute(&mut *tx).await?;
        }
    }
    tx.commit().await?;
    Ok(Ok(rows.len()))
}
