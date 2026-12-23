use crate::{guru::{exam_scope, staff}, Res};
use askama::Template;
use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse},
    routing::get,
    Router,
};
use sqlx::SqlitePool;
use std::collections::HashMap;

#[derive(sqlx::FromRow)]
struct Row {
    id: i64, name: String, nis: String, class: String, exam: String, started: String,
    correct_count: i64, wrong_count: i64, score: f64, minutes: i64, seconds: i64,
}
#[derive(sqlx::FromRow)]
struct Detail { position: i64, body: String, answer: String, answer_key: String }

#[derive(Template)]
#[template(path = "results.html")]
struct ListPage { q: String, kelas: String, ujian: i64, classes: Vec<(String, bool)>, exams: Vec<(i64, String)>,
    rows: Vec<Row>, hal: i64, ada_lagi: bool }
#[derive(Template)]
#[template(path = "result.html")]
struct DetailPage { r: Row, details: Vec<Detail> }

const SELECT: &str = "SELECT a.id, s.name, s.nis, s.class, e.name AS exam,
    strftime('%d-%m-%Y %H:%M', a.started_at, 'unixepoch', '+7 hours') AS started,
    a.correct_count, a.wrong_count, a.score,
    (a.finished_at - a.started_at) / 60 AS minutes, (a.finished_at - a.started_at) % 60 AS seconds
    FROM exam_attempts a JOIN students s ON s.id = a.student_id JOIN exams e ON e.id = a.exam_id
    WHERE a.finished_at IS NOT NULL";

pub fn routes() -> Router<SqlitePool> {
    Router::new().route("/admin/hasil", get(list)).route("/admin/hasil/:id", get(detail))
}

async fn list(State(db): State<SqlitePool>, h: HeaderMap, Query(p): Query<HashMap<String, String>>) -> Res {
    let guru = match staff(&db, &h).await? { Ok(s) => s.guru, Err(r) => return Ok(r) };
    let q = p.get("q").cloned().unwrap_or_default();
    let kelas = p.get("kelas").cloned().unwrap_or_default();
    let ujian: i64 = p.get("ujian").and_then(|v| v.parse().ok()).unwrap_or(0);
    let hal = p.get("hal").and_then(|v| v.parse().ok()).unwrap_or(0i64).clamp(0, 100_000);
    // CSV selalu berisi semua baris; tampilan web 100 per halaman.
    let limit = if p.contains_key("unduh") { -1 } else { 101 };
    let sql = format!("{SELECT} AND instr(lower(s.name || ' ' || s.nis || ' ' || s.class || ' ' || e.name), lower(?1)) > 0
                       AND (?2 = '' OR s.class = ?2) AND (?3 = 0 OR e.id = ?3) AND {}
                       ORDER BY a.finished_at DESC, a.id LIMIT ?4 OFFSET ?5", exam_scope("e", guru));
    let mut rows: Vec<Row> = sqlx::query_as(&sql).bind(&q).bind(&kelas).bind(ujian).bind(limit)
        .bind(if limit < 0 { 0 } else { hal * 100 }).fetch_all(&db).await?;
    if p.contains_key("unduh") {
        // Pemisah titik koma dan BOM agar langsung rapi di Excel berbahasa Indonesia.
        let cell = |v: &str| {
            let guard = if v.starts_with(['=', '+', '-', '@']) { "'" } else { "" };
            format!("\"{guard}{}\"", v.replace('"', "\"\""))
        };
        let mut csv = String::from("\u{feff}Nama;NIS;Kelas;Ujian;Benar;Salah;Nilai;Mulai\r\n");
        for r in &rows {
            csv += &format!("{};{};{};{};{};{};{};{}\r\n", cell(&r.name), cell(&r.nis), cell(&r.class), cell(&r.exam),
                r.correct_count, r.wrong_count, r.score.to_string().replace('.', ","), r.started);
        }
        return Ok(([(header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (header::CONTENT_DISPOSITION, "attachment; filename=nilai.csv")], csv).into_response());
    }
    let all: Vec<String> = sqlx::query_scalar("SELECT DISTINCT class FROM students ORDER BY class").fetch_all(&db).await?;
    let ada_lagi = rows.len() > 100;
    rows.truncate(100);
    let exams = sqlx::query_as(&format!("SELECT e.id, e.name FROM exams e WHERE {} ORDER BY e.starts_at DESC", exam_scope("e", guru)))
        .fetch_all(&db).await?;
    let classes = all.into_iter().map(|c| { let on = c == kelas; (c, on) }).collect();
    Ok(Html(ListPage { q, kelas, ujian, classes, exams, rows, hal, ada_lagi }.render()?).into_response())
}

async fn detail(State(db): State<SqlitePool>, h: HeaderMap, Path(id): Path<i64>) -> Res {
    let guru = match staff(&db, &h).await? { Ok(s) => s.guru, Err(r) => return Ok(r) };
    let row: Option<Row> = sqlx::query_as(&format!("{SELECT} AND a.id = ? AND {}", exam_scope("e", guru))).bind(id).fetch_optional(&db).await?;
    let Some(r) = row else { return Ok(StatusCode::NOT_FOUND.into_response()) };
    let details = sqlx::query_as(
        "SELECT e.position, q.body, COALESCE(s.answer, '-') AS answer, q.answer_key
         FROM exam_attempts a JOIN exam_questions e ON e.exam_id = a.exam_id
         JOIN questions q ON q.id = e.question_id
         LEFT JOIN student_answers s ON s.attempt_id = a.id AND s.question_id = q.id
         WHERE a.id = ? ORDER BY e.position")
        .bind(id).fetch_all(&db).await?;
    Ok(Html(DetailPage { r, details }.render()?).into_response())
}
