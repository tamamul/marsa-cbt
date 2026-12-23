use crate::{hash, session, AppError, CsrfForm, Res};
use askama::Template;
use axum::{
    extract::{Form, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
};
use sqlx::SqlitePool;
use std::collections::HashMap;

#[derive(sqlx::FromRow, Default)]
pub struct Student { id: i64, nis: String, name: String, class: String, username: String }

#[derive(Template)]
#[template(path = "students.html")]
struct Page { csrf: String, q: String, message: String, item: Student, rows: Vec<Student> }

#[derive(serde::Deserialize)]
pub struct StudentForm { csrf: String, nis: String, name: String, class: String, username: String, password: String }

const SELECT: &str = "SELECT s.id, s.nis, s.name, s.class, u.username FROM students s JOIN users u ON u.id = s.user_id";

/// Mengembalikan token CSRF jika pengguna adalah admin.
pub(crate) async fn admin(db: &SqlitePool, h: &HeaderMap) -> Result<Result<String, Response>, AppError> {
    Ok(match session(db, h).await? {
        Some((_, role, csrf)) if role == "admin" => Ok(csrf),
        Some(_) => Err(StatusCode::FORBIDDEN.into_response()),
        None => Err(Redirect::to("/login").into_response()),
    })
}

async fn page(db: &SqlitePool, csrf: String, q: String, item: Student, message: &str) -> Res {
    let sql = format!("{SELECT} WHERE instr(lower(s.name || ' ' || s.nis || ' ' || s.class), lower(?)) > 0 ORDER BY s.class, s.name LIMIT 500");
    let rows = sqlx::query_as(&sql).bind(&q).fetch_all(db).await?;
    let html = Page { csrf, q, message: message.into(), item, rows }.render()?;
    Ok(Html(html).into_response())
}

pub async fn list(State(db): State<SqlitePool>, h: HeaderMap, Query(p): Query<HashMap<String, String>>) -> Res {
    let csrf = match admin(&db, &h).await? { Ok(c) => c, Err(r) => return Ok(r) };
    page(&db, csrf, p.get("q").cloned().unwrap_or_default(), Student::default(), "").await
}

pub async fn edit(State(db): State<SqlitePool>, h: HeaderMap, Path(id): Path<i64>) -> Res {
    let csrf = match admin(&db, &h).await? { Ok(c) => c, Err(r) => return Ok(r) };
    let sql = format!("{SELECT} WHERE s.id = ?");
    let Some(item) = sqlx::query_as(&sql).bind(id).fetch_optional(&db).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    page(&db, csrf, String::new(), item, "").await
}

pub async fn create(State(db): State<SqlitePool>, h: HeaderMap, Form(f): Form<StudentForm>) -> Res {
    save(db, h, 0, f).await
}
pub async fn update(State(db): State<SqlitePool>, h: HeaderMap, Path(id): Path<i64>, Form(f): Form<StudentForm>) -> Res {
    if id <= 0 { return Ok(StatusCode::NOT_FOUND.into_response()); }
    save(db, h, id, f).await
}

async fn save(db: SqlitePool, h: HeaderMap, id: i64, f: StudentForm) -> Res {
    let csrf = match admin(&db, &h).await? { Ok(c) => c, Err(r) => return Ok(r) };
    if csrf != f.csrf { return Ok(StatusCode::FORBIDDEN.into_response()); }
    let item = Student {
        id,
        nis: f.nis.trim().into(),
        name: f.name.trim().into(),
        class: f.class.trim().into(),
        username: f.username.trim().into(),
    };
    let fits = |v: &str, min: usize, max: usize| (min..=max).contains(&v.chars().count());
    let password_ok = (id != 0 && f.password.is_empty()) || fits(&f.password, 8, 128);
    if !(fits(&item.nis, 1, 30) && fits(&item.name, 1, 100) && fits(&item.class, 1, 30)
        && fits(&item.username, 3, 64) && !item.username.contains(char::is_whitespace) && password_ok)
    {
        return page(&db, csrf, String::new(), item, "Periksa isian: username minimal 3 karakter tanpa spasi, password minimal 8 karakter.").await;
    }
    let password_hash = if f.password.is_empty() {
        None
    } else {
        let password = f.password;
        Some(tokio::task::spawn_blocking(move || hash(&password)).await?.map_err(AppError)?)
    };
    match write(&db, &item, password_hash).await {
        Ok(()) => Ok(Redirect::to("/admin/siswa").into_response()),
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() => {
            page(&db, csrf, String::new(), item, "NIS atau username sudah dipakai.").await
        }
        Err(e) => Err(e.into()),
    }
}

async fn write(db: &SqlitePool, s: &Student, password_hash: Option<String>) -> Result<(), sqlx::Error> {
    let mut tx = db.begin().await?;
    if s.id == 0 {
        let user_id = sqlx::query("INSERT INTO users (username, password_hash, role) VALUES (?, ?, 'siswa')")
            .bind(&s.username).bind(password_hash).execute(&mut *tx).await?.last_insert_rowid();
        sqlx::query("INSERT INTO students (user_id, nis, name, class) VALUES (?, ?, ?, ?)")
            .bind(user_id).bind(&s.nis).bind(&s.name).bind(&s.class).execute(&mut *tx).await?;
    } else {
        let user_id: i64 = sqlx::query_scalar("SELECT user_id FROM students WHERE id = ?")
            .bind(s.id).fetch_one(&mut *tx).await?;
        sqlx::query("UPDATE students SET nis = ?, name = ?, class = ? WHERE id = ?")
            .bind(&s.nis).bind(&s.name).bind(&s.class).bind(s.id).execute(&mut *tx).await?;
        sqlx::query("UPDATE users SET username = ?, password_hash = COALESCE(?, password_hash) WHERE id = ?")
            .bind(&s.username).bind(&password_hash).bind(user_id).execute(&mut *tx).await?;
        if password_hash.is_some() {
            sqlx::query("DELETE FROM sessions WHERE user_id = ?").bind(user_id).execute(&mut *tx).await?;
            sqlx::query("DELETE FROM api_tokens WHERE user_id = ?").bind(user_id).execute(&mut *tx).await?;
        }
    }
    tx.commit().await
}

pub async fn delete(State(db): State<SqlitePool>, h: HeaderMap, Path(id): Path<i64>, Form(f): Form<CsrfForm>) -> Res {
    let csrf = match admin(&db, &h).await? { Ok(c) => c, Err(r) => return Ok(r) };
    if csrf != f.csrf { return Ok(StatusCode::FORBIDDEN.into_response()); }
    let attempts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM exam_attempts WHERE student_id = ?")
        .bind(id).fetch_one(&db).await?;
    if attempts > 0 {
        return page(&db, csrf, String::new(), Student::default(), "Siswa sudah memiliki riwayat ujian sehingga tidak bisa dihapus.").await;
    }
    sqlx::query("DELETE FROM users WHERE id = (SELECT user_id FROM students WHERE id = ?)")
        .bind(id).execute(&db).await?;
    Ok(Redirect::to("/admin/siswa").into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn setup(role: &str) -> (SqlitePool, HeaderMap) {
        let db = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1)
            .connect("sqlite::memory:").await.unwrap();
        sqlx::migrate!().run(&db).await.unwrap();
        sqlx::query("INSERT INTO users VALUES (100, 'tester', 'x', ?)").bind(role).execute(&db).await.unwrap();
        sqlx::query("INSERT INTO sessions VALUES ('t', 100, 'c', unixepoch() + 60)").execute(&db).await.unwrap();
        let mut h = HeaderMap::new();
        h.insert("cookie", "session=t".parse().unwrap());
        (db, h)
    }
    fn form(csrf: &str, name: &str) -> Form<StudentForm> {
        Form(StudentForm { csrf: csrf.into(), nis: "1".into(), name: name.into(), class: "X".into(),
            username: "budi".into(), password: "rahasia123".into() })
    }
    async fn names(db: &SqlitePool) -> Vec<String> {
        sqlx::query_scalar("SELECT name FROM students").fetch_all(db).await.unwrap()
    }

    #[tokio::test]
    async fn crud_siswa() {
        let (db, h) = setup("admin").await;
        assert!(create(State(db.clone()), h.clone(), form("c", "Budi")).await.is_ok());
        assert_eq!(names(&db).await, ["Budi"]);
        let id: i64 = sqlx::query_scalar("SELECT id FROM students").fetch_one(&db).await.unwrap();
        assert!(update(State(db.clone()), h.clone(), Path(id), form("c", "Budi S")).await.is_ok());
        assert_eq!(names(&db).await, ["Budi S"]);
        assert!(delete(State(db.clone()), h, Path(id), Form(CsrfForm { csrf: "c".into() })).await.is_ok());
        assert!(names(&db).await.is_empty());
    }

    #[tokio::test]
    async fn akses_ditolak() {
        for (role, csrf) in [("siswa", "c"), ("admin", "salah")] {
            let (db, h) = setup(role).await;
            let res = create(State(db.clone()), h, form(csrf, "Budi")).await.ok().unwrap();
            assert_eq!(res.status(), StatusCode::FORBIDDEN);
            assert!(names(&db).await.is_empty());
        }
    }
}
