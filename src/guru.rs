//! Mapel, akun guru, dan pembatasan akses guru.
use crate::{hash, session, students::admin, AppError, Res};
use askama::Template;
use axum::{
    extract::{Form, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
    routing::get,
    Router,
};
use sqlx::SqlitePool;

pub struct Staff { pub csrf: String, /** 0 = admin, selain itu id user guru. */ pub guru: i64 }

/// Admin atau guru.
pub async fn staff(db: &SqlitePool, h: &HeaderMap) -> Result<Result<Staff, Response>, AppError> {
    let Some((user, role, csrf)) = session(db, h).await? else { return Ok(Err(Redirect::to("/login").into_response())) };
    Ok(match role.as_str() {
        "admin" => Ok(Staff { csrf, guru: 0 }),
        "guru" => Ok(Staff { csrf, guru: user }),
        _ => Err(StatusCode::FORBIDDEN.into_response()),
    })
}

/// (id, nama) mapel yang boleh dipakai.
pub async fn subjects(db: &SqlitePool, guru: i64) -> Result<Vec<(i64, String)>, sqlx::Error> {
    sqlx::query_as("SELECT id, name FROM subjects WHERE ?1 = 0 OR id IN
                    (SELECT subject_id FROM teacher_subjects WHERE user_id = ?1) ORDER BY name")
        .bind(guru).fetch_all(db).await
}

pub async fn owns_question(db: &SqlitePool, guru: i64, id: i64) -> Result<bool, sqlx::Error> {
    if guru == 0 { return Ok(true); }
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM questions q JOIN teacher_subjects t ON t.subject_id = q.subject_id
                        WHERE q.id = ? AND t.user_id = ?)")
        .bind(id).bind(guru).fetch_one(db).await
}

/// Kondisi SQL: semua soal ujian `alias` termasuk mapel guru. `guru` berupa angka dari sesi.
pub fn exam_scope(alias: &str, guru: i64) -> String {
    if guru == 0 { return "1".into(); }
    format!("NOT EXISTS(SELECT 1 FROM exam_questions eq JOIN questions qq ON qq.id = eq.question_id
             WHERE eq.exam_id = {alias}.id AND (qq.subject_id IS NULL OR qq.subject_id NOT IN
             (SELECT subject_id FROM teacher_subjects WHERE user_id = {guru})))")
}

pub async fn owns_exam(db: &SqlitePool, guru: i64, id: i64) -> Result<bool, sqlx::Error> {
    let sql = format!("SELECT EXISTS(SELECT 1 FROM exams e WHERE e.id = ? AND {})", exam_scope("e", guru));
    sqlx::query_scalar(&sql).bind(id).fetch_one(db).await
}

#[derive(Template)]
#[template(path = "subjects.html")]
struct Page { csrf: String, message: String, subjects: Vec<(i64, String)>, teachers: Vec<(i64, String, String)>, orphan: i64 }

pub fn routes() -> Router<SqlitePool> {
    Router::new().route("/admin/mapel", get(list).post(action))
}

async fn page(db: &SqlitePool, csrf: String, message: &str) -> Res {
    let teachers = sqlx::query_as(
        "SELECT u.id, u.username, COALESCE(group_concat(s.name, ', '), '') FROM teachers t
         JOIN users u ON u.id = t.user_id LEFT JOIN teacher_subjects ts ON ts.user_id = u.id
         LEFT JOIN subjects s ON s.id = ts.subject_id GROUP BY u.id ORDER BY u.username").fetch_all(db).await?;
    let orphan = sqlx::query_scalar("SELECT COUNT(*) FROM questions WHERE subject_id IS NULL").fetch_one(db).await?;
    let page = Page { csrf, message: message.into(), subjects: subjects(db, 0).await?, teachers, orphan };
    Ok(Html(page.render()?).into_response())
}

async fn list(State(db): State<SqlitePool>, h: HeaderMap) -> Res {
    let csrf = match admin(&db, &h).await? { Ok(c) => c, Err(r) => return Ok(r) };
    page(&db, csrf, "").await
}

async fn action(State(db): State<SqlitePool>, h: HeaderMap, Form(f): Form<Vec<(String, String)>>) -> Res {
    let csrf = match admin(&db, &h).await? { Ok(c) => c, Err(r) => return Ok(r) };
    let get = |k: &str| f.iter().find(|(n, _)| n == k).map(|(_, v)| v.trim().to_string()).unwrap_or_default();
    if get("csrf") != csrf { return Ok(StatusCode::FORBIDDEN.into_response()); }
    match get("aksi").as_str() {
        "mapel" => {
            let name = get("name");
            if name.is_empty() || name.chars().count() > 80 { return page(&db, csrf, "Nama mapel 1-80 karakter.").await; }
            sqlx::query("INSERT OR IGNORE INTO subjects (name) VALUES (?)").bind(name).execute(&db).await?;
        }
        "pindah" => {
            sqlx::query("UPDATE questions SET subject_id = ? WHERE subject_id IS NULL")
                .bind(get("subject").parse::<i64>().unwrap_or(0)).execute(&db).await?;
        }
        "guru" => {
            let (username, password) = (get("username"), get("password"));
            let ids: Vec<i64> = f.iter().filter(|(n, _)| n == "subject").filter_map(|(_, v)| v.parse().ok()).collect();
            if username.chars().count() < 3 || username.len() > 64 || username.contains(char::is_whitespace)
                || !(10..=128).contains(&password.len()) || ids.is_empty()
            {
                return page(&db, csrf, "Username min. 3 tanpa spasi, password min. 10, pilih minimal satu mapel.").await;
            }
            let password_hash = tokio::task::spawn_blocking(move || hash(&password)).await?.map_err(AppError)?;
            let mut tx = db.begin().await?;
            // Username guru yang sudah ada = ganti password dan mapel.
            let old: Option<(i64, bool)> = sqlx::query_as(
                "SELECT id, EXISTS(SELECT 1 FROM teachers WHERE user_id = users.id) FROM users WHERE username = ?")
                .bind(&username).fetch_optional(&mut *tx).await?;
            let user = match old {
                Some((_, false)) => return page(&db, csrf, "Username sudah dipakai akun lain.").await,
                Some((id, true)) => {
                    sqlx::query("UPDATE users SET password_hash = ? WHERE id = ?").bind(&password_hash).bind(id).execute(&mut *tx).await?;
                    sqlx::query("DELETE FROM sessions WHERE user_id = ?").bind(id).execute(&mut *tx).await?;
                    sqlx::query("DELETE FROM teacher_subjects WHERE user_id = ?").bind(id).execute(&mut *tx).await?;
                    id
                }
                None => {
                    let id = sqlx::query("INSERT INTO users (username, password_hash, role) VALUES (?, ?, 'admin')")
                        .bind(&username).bind(&password_hash).execute(&mut *tx).await?.last_insert_rowid();
                    sqlx::query("INSERT INTO teachers VALUES (?)").bind(id).execute(&mut *tx).await?;
                    id
                }
            };
            for subject in ids {
                sqlx::query("INSERT OR IGNORE INTO teacher_subjects VALUES (?, ?)").bind(user).bind(subject).execute(&mut *tx).await?;
            }
            tx.commit().await?;
        }
        "hapus_guru" => {
            sqlx::query("DELETE FROM users WHERE id = ? AND id IN (SELECT user_id FROM teachers)")
                .bind(get("id").parse::<i64>().unwrap_or(0)).execute(&db).await?;
        }
        _ => return Ok(StatusCode::BAD_REQUEST.into_response()),
    }
    Ok(Redirect::to("/admin/mapel").into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn guru_hanya_mapelnya() {
        let db = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1)
            .connect("sqlite::memory:").await.unwrap();
        sqlx::migrate!().run(&db).await.unwrap();
        for sql in [
            "INSERT INTO users VALUES (5, 'guru', 'x', 'admin')",
            "INSERT INTO teachers VALUES (5)",
            "INSERT INTO sessions VALUES ('t', 5, 'c', unixepoch() + 60)",
            "INSERT INTO subjects VALUES (1, 'MTK'), (2, 'B. Indo')",
            "INSERT INTO teacher_subjects VALUES (5, 1)",
            "INSERT INTO questions (id,body,option_a,option_b,option_c,option_d,option_e,answer_key,weight,subject_id)
             VALUES (1,'s','a','b','c','d','','A',1,1), (2,'s','a','b','c','d','','A',1,2)",
            "INSERT INTO exams VALUES (1, 'U1', 60, 0, 4000000000, 1), (2, 'U2', 60, 0, 4000000000, 1)",
            "INSERT INTO exam_questions VALUES (1,1,1), (2,1,1), (2,2,2)",
        ] { sqlx::query(sql).execute(&db).await.unwrap(); }
        let mut h = HeaderMap::new();
        h.insert("cookie", "session=t".parse().unwrap());
        assert!(admin(&db, &h).await.ok().unwrap().is_err()); // guru bukan admin
        assert_eq!(staff(&db, &h).await.ok().unwrap().ok().unwrap().guru, 5);
        assert!(owns_question(&db, 5, 1).await.unwrap());
        assert!(!owns_question(&db, 5, 2).await.unwrap());
        assert!(owns_exam(&db, 5, 1).await.unwrap());
        assert!(!owns_exam(&db, 5, 2).await.unwrap()); // campur mapel lain
    }
}
