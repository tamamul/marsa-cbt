//! API JSON untuk aplikasi Android. Auth: `Authorization: Bearer <token>` + `X-Device-Id`.
use crate::{questions, token, ujian, verify_login, AppError, Res};
use axum::{
    extract::{Path, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;

pub fn routes() -> Router<SqlitePool> {
    Router::new()
        .route("/api/v1/login", post(login))
        .route("/api/v1/logout", post(logout))
        .route("/api/v1/ujian", get(list))
        .route("/api/v1/ujian/:id", get(show))
        .route("/api/v1/ujian/:id/mulai", post(start))
        .route("/api/v1/ujian/:id/jawab", post(answer))
        .route("/api/v1/ujian/:id/selesai", post(submit))
        .route("/api/v1/gambar/:name", get(image))
}

#[derive(serde::Deserialize)]
struct Login { username: String, password: String, device_id: String }
#[derive(serde::Deserialize)]
struct Start { #[serde(default)] token: String }
#[derive(serde::Deserialize)]
struct Answer { question: i64, answer: String }

fn fail(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

/// Database hanya menyimpan hash token, sehingga salinan database tidak bisa dipakai login.
fn digest(t: &str) -> String {
    Sha256::digest(t.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn bearer(h: &HeaderMap) -> Option<&str> {
    h.get(header::AUTHORIZATION)?.to_str().ok()?.strip_prefix("Bearer ")
}

/// student_id dari token yang masih berlaku dan cocok dengan perangkatnya.
async fn auth(db: &SqlitePool, h: &HeaderMap) -> Result<Result<i64, Response>, AppError> {
    let device = h.get("x-device-id").and_then(|v| v.to_str().ok()).unwrap_or_default();
    let id = match bearer(h) {
        Some(t) => sqlx::query_scalar(
            "SELECT s.id FROM api_tokens t JOIN students s ON s.user_id = t.user_id
             WHERE t.token_hash = ? AND t.device_id = ? AND t.expires_at > unixepoch()")
            .bind(digest(t)).bind(device).fetch_optional(db).await?,
        None => None,
    };
    Ok(id.ok_or_else(|| fail(StatusCode::UNAUTHORIZED, "Sesi tidak berlaku, silakan login lagi.")))
}

macro_rules! student {
    ($db:expr, $h:expr) => {
        match auth($db, $h).await? { Ok(id) => id, Err(r) => return Ok(r) }
    };
}

/// Login di perangkat baru otomatis mengeluarkan perangkat lama.
async fn login(State(db): State<SqlitePool>, Json(f): Json<Login>) -> Res {
    if !(8..=128).contains(&f.device_id.len()) {
        return Ok(fail(StatusCode::BAD_REQUEST, "device_id tidak valid."));
    }
    let user = verify_login(&db, &f.username, f.password).await?;
    let Some((user, _)) = user.filter(|(_, role)| role == "siswa") else {
        return Ok(fail(StatusCode::UNAUTHORIZED, "Username atau password salah, atau terlalu banyak percobaan."));
    };
    let t = token();
    let mut tx = db.begin().await?;
    sqlx::query("DELETE FROM api_tokens WHERE user_id = ?").bind(user).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO api_tokens VALUES (?, ?, ?, unixepoch() + 28800)")
        .bind(digest(&t)).bind(user).bind(&f.device_id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(json!({ "token": t, "expires_in": 28800 })).into_response())
}

async fn logout(State(db): State<SqlitePool>, h: HeaderMap) -> Res {
    student!(&db, &h);
    sqlx::query("DELETE FROM api_tokens WHERE token_hash = ?")
        .bind(bearer(&h).map(digest)).execute(&db).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn list(State(db): State<SqlitePool>, h: HeaderMap) -> Res {
    let id = student!(&db, &h);
    Ok(Json(ujian::exams_for(&db, id).await?).into_response())
}

async fn start(State(db): State<SqlitePool>, h: HeaderMap, Path(exam): Path<i64>, Json(f): Json<Start>) -> Res {
    let id = student!(&db, &h);
    if !ujian::start_exam(&db, id, exam, &f.token).await? {
        return Ok(fail(StatusCode::FORBIDDEN, "Token ujian salah."));
    }
    if ujian::open(&db, id, exam).await?.is_none() {
        return Ok(fail(StatusCode::CONFLICT, "Ujian tidak tersedia atau sudah dikerjakan."));
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn show(State(db): State<SqlitePool>, h: HeaderMap, Path(exam): Path<i64>) -> Res {
    let id = student!(&db, &h);
    let Some((attempt, remaining)) = ujian::open(&db, id, exam).await? else {
        return Ok(fail(StatusCode::CONFLICT, "Ujian belum dimulai atau sudah selesai."));
    };
    if remaining <= 0 {
        ujian::finish(&db, attempt).await?;
        return Ok(fail(StatusCode::CONFLICT, "Waktu ujian habis."));
    }
    let soal = ujian::questions_for(&db, attempt, exam).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(json!({ "sisa_detik": remaining, "soal": soal }))).into_response())
}

async fn answer(State(db): State<SqlitePool>, h: HeaderMap, Path(exam): Path<i64>, Json(f): Json<Answer>) -> Res {
    let id = student!(&db, &h);
    if !["A", "B", "C", "D"].contains(&f.answer.as_str()) {
        return Ok(fail(StatusCode::BAD_REQUEST, "Jawaban harus A-D."));
    }
    Ok(if ujian::save_answer(&db, id, exam, f.question, &f.answer).await? {
        StatusCode::NO_CONTENT.into_response()
    } else {
        fail(StatusCode::CONFLICT, "Jawaban ditolak: ujian sudah selesai.")
    })
}

async fn submit(State(db): State<SqlitePool>, h: HeaderMap, Path(exam): Path<i64>) -> Res {
    let id = student!(&db, &h);
    if let Some((attempt, _)) = ujian::open(&db, id, exam).await? { ujian::finish(&db, attempt).await?; }
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn image(State(db): State<SqlitePool>, h: HeaderMap, Path(name): Path<String>) -> Res {
    let id = student!(&db, &h);
    let allowed: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM exam_attempts a JOIN exam_questions e ON e.exam_id = a.exam_id
         JOIN questions q ON q.id = e.question_id
         WHERE a.student_id = ? AND a.finished_at IS NULL AND ? IN (q.image_path, q.image_a, q.image_b, q.image_c, q.image_d)")
        .bind(id).bind(&name).fetch_one(&db).await?;
    if allowed == 0 { return Ok(fail(StatusCode::FORBIDDEN, "Tidak diizinkan.")); }
    questions::send_image(&db, &name).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn token_perangkat_kelas_dan_token_ujian() {
        let db = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1)
            .connect("sqlite::memory:").await.unwrap();
        sqlx::migrate!().run(&db).await.unwrap();
        for sql in [
            "INSERT INTO users VALUES (1, 's', 'x', 'siswa')",
            "INSERT INTO students VALUES (1, 1, '1', 'Budi', 'X TKJ 1')",
            "INSERT INTO exams VALUES (1, 'A', 60, 0, 4000000000, 1), (2, 'B', 60, 0, 4000000000, 1)",
            "INSERT INTO exam_tokens VALUES (1, 'ABC123')",
            "INSERT INTO exam_classes VALUES (1, 'x tkj 1'), (2, 'XI AKL')",
        ] { sqlx::query(sql).execute(&db).await.unwrap(); }
        sqlx::query("INSERT INTO api_tokens VALUES (?, 1, 'hp-budi-01', unixepoch() + 60)")
            .bind(digest("t")).execute(&db).await.unwrap();

        let mut h = HeaderMap::new();
        h.insert("authorization", "Bearer t".parse().unwrap());
        h.insert("x-device-id", "hp-lain-02".parse().unwrap());
        assert!(auth(&db, &h).await.ok().unwrap().is_err());
        h.insert("x-device-id", "hp-budi-01".parse().unwrap());
        assert_eq!(auth(&db, &h).await.ok().unwrap().unwrap(), 1);

        assert_eq!(ujian::exams_for(&db, 1).await.unwrap().len(), 1);
        assert!(!ujian::start_exam(&db, 1, 1, "salah").await.unwrap());
        assert!(ujian::start_exam(&db, 1, 1, "abc123").await.unwrap());
        assert!(ujian::start_exam(&db, 1, 1, "").await.unwrap()); // lanjut tanpa token
        ujian::start_exam(&db, 1, 2, "").await.unwrap(); // bukan kelasnya
        assert!(ujian::open(&db, 1, 2).await.unwrap().is_none());
    }
}
