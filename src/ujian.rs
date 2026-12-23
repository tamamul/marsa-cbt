use crate::{session, AppError, CsrfForm, Res};
use askama::Template;
use axum::{
    extract::{Form, Path, State},
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
    Router,
};
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;

#[derive(sqlx::FromRow, serde::Serialize)]
pub(crate) struct Item { pub id: i64, pub name: String, pub duration_minutes: i64, pub done: bool, pub need_token: bool }
/// Sengaja tanpa kunci jawaban dan bobot.
#[derive(sqlx::FromRow, serde::Serialize)]
pub(crate) struct Soal { id: i64, body: String, image_path: Option<String>, option_a: String, option_b: String, option_c: String, option_d: String, answer: String, image_a: Option<String>, image_b: Option<String>, image_c: Option<String>, image_d: Option<String>, #[sqlx(skip)] urutan: Vec<&'static str> }

impl Soal {
    /// (huruf tampil, nilai asli, teks, gambar, terpilih) sesuai urutan acak.
    fn pilihan(&self) -> Vec<(&'static str, &'static str, &str, Option<&str>, bool)> {
        self.urutan.iter().zip(["A", "B", "C", "D"]).map(|(&asli, huruf)| {
            let (teks, gambar) = match asli {
                "A" => (&self.option_a, &self.image_a),
                "B" => (&self.option_b, &self.image_b),
                "C" => (&self.option_c, &self.image_c),
                _ => (&self.option_d, &self.image_d),
            };
            (huruf, asli, teks.as_str(), gambar.as_deref(), self.answer == asli)
        }).collect()
    }
}

/// Acak yang tetap sama untuk satu percobaan, sehingga tidak berubah saat dimuat ulang.
fn kunci_acak(attempt: i64, question: i64, extra: &str) -> Vec<u8> {
    Sha256::digest(format!("{attempt}:{question}:{extra}")).to_vec()
}

#[derive(Template)]
#[template(path = "student.html")]
struct ListPage { csrf: String, name: String, exams: Vec<Item> }
#[derive(Template)]
#[template(path = "exam.html")]
struct ExamPage { csrf: String, id: i64, remaining: i64, questions: Vec<Soal> }

#[derive(serde::Deserialize)]
struct Answer { csrf: String, question: i64, answer: String }
#[derive(serde::Deserialize)]
struct StartForm { csrf: String, #[serde(default)] exam_token: String }

/// Ujian `e` berlaku untuk siswa ini (tanpa daftar kelas = semua kelas).
const FOR_CLASS: &str = "(NOT EXISTS(SELECT 1 FROM exam_classes c WHERE c.exam_id = e.id)
    OR EXISTS(SELECT 1 FROM exam_classes c JOIN students st ON c.class = st.class WHERE c.exam_id = e.id AND st.id = ?))";

pub(crate) async fn exams_for(db: &SqlitePool, student_id: i64) -> Result<Vec<Item>, sqlx::Error> {
    let sql = format!(
        "SELECT e.id, e.name, e.duration_minutes, a.finished_at IS NOT NULL AS done,
                a.id IS NULL AND EXISTS(SELECT 1 FROM exam_tokens t WHERE t.exam_id = e.id) AS need_token
         FROM exams e LEFT JOIN exam_attempts a ON a.exam_id = e.id AND a.student_id = ?
         WHERE e.is_active = 1 AND unixepoch() >= e.starts_at AND unixepoch() < e.ends_at AND {FOR_CLASS}
         ORDER BY e.starts_at");
    sqlx::query_as(&sql).bind(student_id).bind(student_id).fetch_all(db).await
}

/// false jika token salah. Melanjutkan ujian yang sudah dimulai tidak butuh token.
pub(crate) async fn start_exam(db: &SqlitePool, student_id: i64, exam: i64, input: &str) -> Result<bool, sqlx::Error> {
    if open(db, student_id, exam).await?.is_some() { return Ok(true); }
    let token: Option<String> = sqlx::query_scalar("SELECT token FROM exam_tokens WHERE exam_id = ?")
        .bind(exam).fetch_optional(db).await?;
    if token.is_some_and(|t| !t.eq_ignore_ascii_case(input.trim())) { return Ok(false); }
    begin(db, student_id, exam).await?;
    Ok(true)
}

pub fn routes() -> Router<SqlitePool> {
    Router::new()
        .route("/siswa", get(list))
        .route("/siswa/ujian/:id", get(show))
        .route("/siswa/ujian/:id/mulai", post(start))
        .route("/siswa/ujian/:id/jawab", post(answer))
        .route("/siswa/ujian/:id/selesai", post(submit))
        .route("/siswa/ujian/:id/pelanggaran", post(violation))
        .route("/exam.js", get(|| async { ([(header::CONTENT_TYPE, "text/javascript")], include_str!("exam.js")) }))
}

/// (student_id, nama, csrf)
async fn student(db: &SqlitePool, h: &HeaderMap) -> Result<Result<(i64, String, String), Response>, AppError> {
    let Some((user, role, csrf)) = session(db, h).await? else { return Ok(Err(Redirect::to("/login").into_response())) };
    if role != "siswa" { return Ok(Err(StatusCode::FORBIDDEN.into_response())); }
    let (id, name): (i64, String) = sqlx::query_as("SELECT id, name FROM students WHERE user_id = ?")
        .bind(user).fetch_one(db).await?;
    Ok(Ok((id, name, csrf)))
}

async fn list(State(db): State<SqlitePool>, h: HeaderMap) -> Res {
    let (student_id, name, csrf) = match student(&db, &h).await? { Ok(s) => s, Err(r) => return Ok(r) };
    let exams = exams_for(&db, student_id).await?;
    Ok(Html(ListPage { csrf, name, exams }.render()?).into_response())
}

async fn begin(db: &SqlitePool, student_id: i64, exam: i64) -> Result<(), sqlx::Error> {
    let sql = format!(
        "INSERT OR IGNORE INTO exam_attempts (exam_id, student_id, started_at, deadline_at)
         SELECT e.id, ?, unixepoch(), MIN(unixepoch() + e.duration_minutes * 60, e.ends_at) FROM exams e
         WHERE e.id = ? AND e.is_active = 1 AND unixepoch() >= e.starts_at AND unixepoch() < e.ends_at AND {FOR_CLASS}");
    sqlx::query(&sql).bind(student_id).bind(exam).bind(student_id).execute(db).await.map(|_| ())
}

async fn start(
    State(db): State<SqlitePool>,
    h: HeaderMap,
    Path(exam): Path<i64>,
    Form(f): Form<StartForm>,
) -> Res {
    let (student_id, _, csrf) = match student(&db, &h).await? {
        Ok(s) => s,
        Err(r) => return Ok(r),
    };

    if csrf != f.csrf {
        return Ok(StatusCode::FORBIDDEN.into_response());
    }

    if !start_exam(&db, student_id, exam, &f.exam_token).await? {
        return Ok(Html(
            "Token ujian salah. <a href=\"/siswa\">Kembali</a>"
        ).into_response());
    }

    Ok(Redirect::to(&format!("/siswa/ujian/{exam}")).into_response())
}

/// (attempt_id, sisa detik) untuk percobaan yang belum selesai milik siswa ini.
pub(crate) async fn open(db: &SqlitePool, student_id: i64, exam: i64) -> Result<Option<(i64, i64)>, sqlx::Error> {
    sqlx::query_as("SELECT id, deadline_at - unixepoch() FROM exam_attempts
                    WHERE student_id = ? AND exam_id = ? AND finished_at IS NULL")
        .bind(student_id).bind(exam).fetch_optional(db).await
}

pub(crate) async fn questions_for(db: &SqlitePool, attempt: i64, exam: i64) -> Result<Vec<Soal>, sqlx::Error> {
    let mut soal: Vec<Soal> = sqlx::query_as(
        "SELECT q.id, q.body, q.image_path, q.option_a, q.option_b, q.option_c, q.option_d, q.image_a, q.image_b, q.image_c, q.image_d,
                COALESCE(s.answer, '') AS answer
         FROM exam_questions e JOIN questions q ON q.id = e.question_id
         LEFT JOIN student_answers s ON s.question_id = q.id AND s.attempt_id = ?
         WHERE e.exam_id = ? ORDER BY e.position")
        .bind(attempt).bind(exam).fetch_all(db).await?;
    let acak: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM exam_shuffle WHERE exam_id = ?)")
        .bind(exam).fetch_one(db).await?;
    if acak { soal.sort_by_cached_key(|q| kunci_acak(attempt, q.id, "")); }
    for q in &mut soal {
        q.urutan = vec!["A", "B", "C", "D"];
        if acak { q.urutan.sort_by_cached_key(|o| kunci_acak(attempt, q.id, o)); }
    }
    Ok(soal)
}

async fn show(State(db): State<SqlitePool>, h: HeaderMap, Path(exam): Path<i64>) -> Res {
    let (student_id, _, csrf) = match student(&db, &h).await? { Ok(s) => s, Err(r) => return Ok(r) };
    let Some((attempt, remaining)) = open(&db, student_id, exam).await? else {
        return Ok(Redirect::to("/siswa").into_response());
    };
    if remaining <= 0 {
        finish(&db, attempt).await?;
        return Ok(Redirect::to("/siswa").into_response());
    }
    let questions = questions_for(&db, attempt, exam).await?;
    let html = ExamPage { csrf, id: exam, remaining, questions }.render()?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Html(html)).into_response())
}

pub(crate) async fn save_answer(db: &SqlitePool, student_id: i64, exam: i64, question: i64, answer: &str) -> Result<bool, sqlx::Error> {
    let done = sqlx::query(
        "INSERT INTO student_answers (attempt_id, question_id, answer, saved_at)
         SELECT a.id, e.question_id, ?, unixepoch() FROM exam_attempts a
         JOIN exam_questions e ON e.exam_id = a.exam_id
         WHERE a.student_id = ? AND a.exam_id = ? AND e.question_id = ?
           AND a.finished_at IS NULL AND a.deadline_at > unixepoch()
         ON CONFLICT (attempt_id, question_id) DO UPDATE SET answer = excluded.answer, saved_at = excluded.saved_at")
        .bind(answer).bind(student_id).bind(exam).bind(question).execute(db).await?;
    Ok(done.rows_affected() == 1)
}

async fn answer(State(db): State<SqlitePool>, h: HeaderMap, Path(exam): Path<i64>, Form(f): Form<Answer>) -> Res {
    let (student_id, _, csrf) = match student(&db, &h).await? { Ok(s) => s, Err(_) => return Ok(StatusCode::UNAUTHORIZED.into_response()) };
    if csrf != f.csrf { return Ok(StatusCode::FORBIDDEN.into_response()); }
    if !["A", "B", "C", "D"].contains(&f.answer.as_str()) { return Ok(StatusCode::BAD_REQUEST.into_response()); }
    let saved = save_answer(&db, student_id, exam, f.question, &f.answer).await?;
    Ok(if saved { StatusCode::NO_CONTENT } else { StatusCode::CONFLICT }.into_response())
}

/// Hanya tercatat untuk ujian yang masih berjalan; maksimal 200 per percobaan.
pub(crate) async fn log_violation(db: &SqlitePool, student_id: i64, exam: i64, kind: &str) -> Result<(), sqlx::Error> {
    let kind: String = kind.chars().take(40).collect();
    sqlx::query(
        "INSERT INTO violations (attempt_id, kind, at) SELECT a.id, ?, unixepoch() FROM exam_attempts a
         WHERE a.student_id = ? AND a.exam_id = ? AND a.finished_at IS NULL
           AND (SELECT COUNT(*) FROM violations v WHERE v.attempt_id = a.id) < 200")
        .bind(kind).bind(student_id).bind(exam).execute(db).await.map(|_| ())
}

#[derive(serde::Deserialize)]
struct Violation { csrf: String, jenis: String }

async fn violation(State(db): State<SqlitePool>, h: HeaderMap, Path(exam): Path<i64>, Form(f): Form<Violation>) -> Res {
    let (student_id, _, csrf) = match student(&db, &h).await? { Ok(s) => s, Err(r) => return Ok(r) };
    if csrf != f.csrf { return Ok(StatusCode::FORBIDDEN.into_response()); }
    log_violation(&db, student_id, exam, &f.jenis).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Menilai satu kali saja. UPDATE pertama mengunci data sehingga submit ganda tidak berpengaruh.
pub(crate) async fn finish(db: &SqlitePool, attempt: i64) -> Result<bool, sqlx::Error> {
    let mut tx = db.begin().await?;
    let locked = sqlx::query("UPDATE exam_attempts SET finished_at = MIN(unixepoch(), deadline_at) WHERE id = ? AND finished_at IS NULL")
        .bind(attempt).execute(&mut *tx).await?;
    if locked.rows_affected() == 0 { return Ok(false); }
    sqlx::query(
        "UPDATE exam_attempts SET (correct_count, wrong_count, score) = (
           SELECT COUNT(CASE WHEN s.answer = q.answer_key THEN 1 END),
                  COUNT(*) - COUNT(CASE WHEN s.answer = q.answer_key THEN 1 END),
                  ROUND(100.0 * TOTAL(CASE WHEN s.answer = q.answer_key THEN q.weight END) / SUM(q.weight), 2)
           FROM exam_questions e JOIN questions q ON q.id = e.question_id
           LEFT JOIN student_answers s ON s.question_id = e.question_id AND s.attempt_id = exam_attempts.id
           WHERE e.exam_id = exam_attempts.exam_id)
         WHERE id = ?").bind(attempt).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(true)
}

async fn submit(State(db): State<SqlitePool>, h: HeaderMap, Path(exam): Path<i64>, Form(f): Form<CsrfForm>) -> Res {
    let (student_id, _, csrf) = match student(&db, &h).await? { Ok(s) => s, Err(r) => return Ok(r) };
    if csrf != f.csrf { return Ok(StatusCode::FORBIDDEN.into_response()); }
    if let Some((attempt, _)) = open(&db, student_id, exam).await? { finish(&db, attempt).await?; }
    Ok(Redirect::to("/siswa").into_response())
}

async fn expire(db: &SqlitePool) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM api_tokens WHERE expires_at <= unixepoch()").execute(db).await?;
    let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM exam_attempts WHERE finished_at IS NULL AND deadline_at <= unixepoch()")
        .fetch_all(db).await?;
    for id in ids { finish(db, id).await?; }
    Ok(())
}
/// Menyelesaikan ujian yang waktunya habis walaupun browser siswa sudah ditutup.
pub async fn expire_loop(db: SqlitePool) {
    let mut every = tokio::time::interval(std::time::Duration::from_secs(20));
    loop {
        every.tick().await;
        if let Err(e) = expire(&db).await { eprintln!("expire: {e}"); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn jawaban_nilai_dan_waktu_habis() {
        let db = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1)
            .connect("sqlite::memory:").await.unwrap();
        sqlx::migrate!().run(&db).await.unwrap();
        for sql in [
            "INSERT INTO users VALUES (1, 's', 'x', 'siswa')",
            "INSERT INTO students VALUES (1, 1, '1', 'Budi', 'X')",
            "INSERT INTO questions (id,body,image_path,option_a,option_b,option_c,option_d,option_e,answer_key,weight) VALUES (1,'s',NULL,'a','b','c','d','','A',3), (2,'s',NULL,'a','b','c','d','','B',1)",
            "INSERT INTO exams VALUES (1, 'UAS', 60, 0, 4000000000, 1)",
            "INSERT INTO exam_questions VALUES (1,1,1), (1,2,2)",
        ] { sqlx::query(sql).execute(&db).await.unwrap(); }
        begin(&db, 1, 1).await.unwrap();
        assert!(save_answer(&db, 1, 1, 1, "A").await.unwrap());
        assert!(!save_answer(&db, 2, 1, 1, "B").await.unwrap()); // bukan pemilik
        sqlx::query("UPDATE exam_attempts SET deadline_at = 0").execute(&db).await.unwrap();
        assert!(!save_answer(&db, 1, 1, 2, "B").await.unwrap()); // waktu habis
        expire(&db).await.unwrap();
        let result: (i64, i64, f64) = sqlx::query_as("SELECT correct_count, wrong_count, score FROM exam_attempts")
            .fetch_one(&db).await.unwrap();
        assert_eq!(result, (1, 1, 75.0));
        assert!(!finish(&db, 1).await.unwrap()); // tidak dinilai dua kali
    }
}
