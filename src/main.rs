mod api;
mod exams;
mod guru;
mod hasil;
mod pantau;
mod questions;
mod students;
mod ujian;
use argon2::{password_hash::SaltString, Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use askama::Template;
use axum::{
    extract::{Form, State},
    http::{header, HeaderMap, StatusCode},
    response::{AppendHeaders, Html, IntoResponse, Redirect, Response},
    routing::{get, post},
    Router,
};
use sqlx::{sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous}, SqlitePool};
use std::{collections::HashMap, env, str::FromStr, sync::{LazyLock, Mutex}, time::{Duration, Instant}};

type Res = Result<Response, AppError>;
struct AppError(String);
impl<E: std::error::Error> From<E> for AppError {
    fn from(e: E) -> Self { AppError(e.to_string()) }
}
impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        eprintln!("error: {}", self.0);
        (StatusCode::INTERNAL_SERVER_ERROR, "Terjadi kesalahan pada server").into_response()
    }
}

#[derive(Template)]
#[template(path = "login.html")]
struct LoginPage { csrf: String, error: &'static str }
#[derive(Template)]
#[template(path = "dashboard.html")]
struct Dashboard { csrf: String, stats: Vec<(&'static str, i64)> }

#[derive(serde::Deserialize)]
struct LoginForm { username: String, password: String, csrf: String }
#[derive(serde::Deserialize)]
struct CsrfForm { csrf: String }

fn token() -> String {
    rand::random::<[u8; 32]>().iter().map(|b| format!("{b:02x}")).collect()
}
fn hash(password: &str) -> Result<String, String> {
    let salt = SaltString::encode_b64(&rand::random::<[u8; 16]>()).map_err(|e| e.to_string())?;
    Argon2::default().hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string()).map_err(|e| e.to_string())
}
/// Argon2 memakai ~19 MB per proses; dibatasi agar ratusan login serentak tidak menghabiskan RAM.
static HASH_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
/// username -> (jumlah gagal, waktu gagal terakhir)
static FAILS: LazyLock<Mutex<HashMap<String, (u32, Instant)>>> = LazyLock::new(Default::default);

/// (user_id, role) jika benar. 8x gagal = username dikunci 1 menit.
async fn verify_login(db: &SqlitePool, username: &str, password: String) -> Result<Option<(i64, String)>, AppError> {
    let username = username.trim();
    if username.len() > 64 || password.len() > 128 { return Ok(None); }
    let key = username.to_lowercase();
    {
        let mut fails = FAILS.lock().unwrap();
        fails.retain(|_, (_, at)| at.elapsed() < Duration::from_secs(60));
        if fails.get(&key).is_some_and(|(n, _)| *n >= 8) { return Ok(None); }
    }
    let user: Option<(i64, String, String)> =
        sqlx::query_as("SELECT id, password_hash, CASE WHEN EXISTS(SELECT 1 FROM teachers g WHERE g.user_id = users.id) THEN 'guru' ELSE role END FROM users WHERE username = ?")
            .bind(username).fetch_optional(db).await?;
    let mut ok = None;
    if let Some((id, stored, role)) = user {
        let _slot = HASH_SLOTS.acquire().await?;
        let valid = tokio::task::spawn_blocking(move || {
            PasswordHash::new(&stored)
                .map(|p| Argon2::default().verify_password(password.as_bytes(), &p).is_ok())
                .unwrap_or(false)
        }).await?;
        if valid { ok = Some((id, role)); }
    }
    let mut fails = FAILS.lock().unwrap();
    if ok.is_some() {
        fails.remove(&key);
    } else {
        let e = fails.entry(key).or_insert((0, Instant::now()));
        *e = (e.0 + 1, Instant::now());
    }
    Ok(ok)
}

fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers.get_all(header::COOKIE).iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|p| p.trim().split_once('=').filter(|(k, _)| *k == name).map(|(_, v)| v.to_string()))
}
fn set_cookie(name: &str, value: &str, max_age: i64) -> String {
    let secure = if env::var("COOKIE_SECURE").as_deref() == Ok("true") { "; Secure" } else { "" };
    format!("{name}={value}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age}{secure}")
}

/// (user_id, role, csrf) untuk sesi yang masih berlaku; waktu memakai jam server.
async fn session(db: &SqlitePool, h: &HeaderMap) -> Result<Option<(i64, String, String)>, sqlx::Error> {
    let Some(t) = cookie(h, "session") else { return Ok(None) };
    sqlx::query_as("SELECT u.id, CASE WHEN EXISTS(SELECT 1 FROM teachers g WHERE g.user_id = u.id) THEN 'guru' ELSE u.role END, s.csrf FROM sessions s JOIN users u ON u.id = s.user_id
                    WHERE s.token = ? AND s.expires_at > unixepoch()")
        .bind(t).fetch_optional(db).await
}

fn login_view(error: &'static str) -> Res {
    let csrf = token();
    let html = LoginPage { csrf: csrf.clone(), error }.render()?;
    Ok((AppendHeaders([(header::SET_COOKIE, set_cookie("login_csrf", &csrf, 3600))]), Html(html)).into_response())
}
async fn login_page() -> Res { login_view("") }

async fn login(State(db): State<SqlitePool>, h: HeaderMap, Form(f): Form<LoginForm>) -> Res {
    if cookie(&h, "login_csrf").as_deref() != Some(f.csrf.as_str()) {
        return Ok(StatusCode::FORBIDDEN.into_response());
    }
    let Some((id, role)) = verify_login(&db, &f.username, f.password).await? else {
        return login_view("Username atau password salah, atau terlalu banyak percobaan.");
    };

    sqlx::query("DELETE FROM sessions WHERE expires_at <= unixepoch()").execute(&db).await?;
    let t = token();
    sqlx::query("INSERT INTO sessions VALUES (?, ?, ?, unixepoch() + 28800)")
        .bind(&t).bind(id).bind(token()).execute(&db).await?;
    let to = match role.as_str() { "admin" => "/admin", "guru" => "/admin/soal", _ => "/siswa" };
    Ok((AppendHeaders([(header::SET_COOKIE, set_cookie("session", &t, 28800))]), Redirect::to(to)).into_response())
}

async fn logout(State(db): State<SqlitePool>, h: HeaderMap, Form(f): Form<CsrfForm>) -> Res {
    match session(&db, &h).await? {
        Some((_, _, csrf)) if csrf == f.csrf => {}
        _ => return Ok(StatusCode::FORBIDDEN.into_response()),
    }
    sqlx::query("DELETE FROM sessions WHERE token = ?").bind(cookie(&h, "session")).execute(&db).await?;
    Ok((AppendHeaders([(header::SET_COOKIE, set_cookie("session", "", 0))]), Redirect::to("/login")).into_response())
}

async fn admin(State(db): State<SqlitePool>, h: HeaderMap) -> Res {
    let csrf = match session(&db, &h).await? {
        Some((_, role, csrf)) if role == "admin" => csrf,
        Some(_) => return Ok(StatusCode::FORBIDDEN.into_response()),
        None => return Ok(Redirect::to("/login").into_response()),
    };
    let mut stats = Vec::new();
    for (label, sql) in [
        ("Total siswa", "SELECT COUNT(*) FROM students"),
        ("Total soal", "SELECT COUNT(*) FROM questions"),
        ("Total ujian", "SELECT COUNT(*) FROM exams"),
        ("Ujian aktif", "SELECT COUNT(*) FROM exams WHERE is_active = 1 AND unixepoch() >= starts_at AND unixepoch() < ends_at"),
        ("Peserta sudah mengerjakan", "SELECT COUNT(DISTINCT student_id) FROM exam_attempts WHERE finished_at IS NOT NULL"),
    ] {
        stats.push((label, sqlx::query_scalar(sql).fetch_one(&db).await?));
    }
    Ok(Html(Dashboard { csrf, stats }.render()?).into_response())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let url = env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite://marsa.db".into());
    let options = SqliteConnectOptions::from_str(&url)?
        .create_if_missing(true).foreign_keys(true).journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal).busy_timeout(Duration::from_secs(15));
    let db = SqlitePoolOptions::new().max_connections(16).acquire_timeout(Duration::from_secs(30))
        .connect_with(options).await?;
    sqlx::migrate!().run(&db).await?;

    let admins: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE role = 'admin'").fetch_one(&db).await?;
    if admins == 0 {
        let user = env::var("ADMIN_USERNAME")?;
        let pass = env::var("ADMIN_PASSWORD")?;
        if user.trim().is_empty() || pass.len() < 10 {
            return Err("ADMIN_USERNAME wajib diisi dan ADMIN_PASSWORD minimal 10 karakter".into());
        }
        sqlx::query("INSERT INTO users (username, password_hash, role) VALUES (?, ?, 'admin')")
            .bind(user.trim()).bind(hash(&pass)?).execute(&db).await?;
    }

    tokio::spawn(ujian::expire_loop(db.clone()));
    let app = Router::new()
        .route("/", get(|| async { Redirect::to("/login") }))
        .route("/health", get(|State(db): State<SqlitePool>| async move {
            match sqlx::query("SELECT 1").execute(&db).await {
                Ok(_) => StatusCode::OK,
                Err(_) => StatusCode::SERVICE_UNAVAILABLE,
            }
        }))
        .route("/style.css", get(|| async {
            ([(header::CONTENT_TYPE, "text/css")], include_str!("style.css"))
        }))
        .route("/login", get(login_page).post(login))
        .route("/logout", post(logout))
        .route("/admin", get(admin))
        .merge(api::routes())
        .merge(guru::routes())
        .merge(ujian::routes())
        .merge(questions::routes())
        .merge(exams::routes())
        .merge(hasil::routes())
        .merge(pantau::routes())
        .route("/admin/siswa", get(students::list).post(students::create))
        .route("/admin/siswa/:id", get(students::edit).post(students::update))
        .route("/admin/siswa/:id/hapus", post(students::delete))
        .with_state(db);
    let listener = tokio::net::TcpListener::bind("0.0.0.0:8091").await?;
    axum::serve(listener, app).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn login_admin_siswa_dan_hak_akses() {
        let db = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1)
            .connect("sqlite::memory:").await.unwrap();
        sqlx::migrate!().run(&db).await.unwrap();
        for (user, role) in [("guru", "admin"), ("budi", "siswa")] {
            sqlx::query("INSERT INTO users (username, password_hash, role) VALUES (?, ?, ?)")
                .bind(user).bind(hash("rahasia12345").unwrap()).bind(role).execute(&db).await.unwrap();
        }
        let mut h = HeaderMap::new();
        h.insert("cookie", "login_csrf=c".parse().unwrap());
        for (user, password, to) in [("guru", "rahasia12345", Some("/admin")),
                                     ("budi", "rahasia12345", Some("/siswa")),
                                     ("budi", "salah", None)] {
            let form = LoginForm { username: user.into(), password: password.into(), csrf: "c".into() };
            let res = login(State(db.clone()), h.clone(), Form(form)).await.ok().unwrap();
            assert_eq!(res.headers().get("location").map(|v| v.to_str().unwrap()), to);
        }
        let token: String = sqlx::query_scalar("SELECT s.token FROM sessions s JOIN users u ON u.id = s.user_id WHERE u.role = 'siswa'")
            .fetch_one(&db).await.unwrap();
        let mut siswa = HeaderMap::new();
        siswa.insert("cookie", format!("session={token}").parse().unwrap());
        let res = admin(State(db), siswa).await.ok().unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
    }
}
