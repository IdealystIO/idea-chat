//! Migration 0012 repairs the colours 0006 wrote. `CHAT_TEST_DATABASE_URL` as in `db.rs`.

use chat_db::{Db, NewAccount, NewSpace};
use sqlx::Connection;

async fn db() -> Option<Db> {
    let Ok(base) = std::env::var("CHAT_TEST_DATABASE_URL") else {
        eprintln!("CHAT_TEST_DATABASE_URL not set; skipping");
        return None;
    };
    let name = format!("chat_test_{}", uuid::Uuid::now_v7().simple());
    let mut admin = sqlx::PgConnection::connect(&base).await.expect("connect to the test server");
    sqlx::query(&format!("CREATE DATABASE {name}")).execute(&mut admin).await.unwrap();
    let url = match base.rsplit_once('/') {
        Some((server, _)) => format!("{server}/{name}"),
        None => panic!("CHAT_TEST_DATABASE_URL must name a database"),
    };
    Some(Db::connect(&url).await.expect("migrate"))
}

#[tokio::test]
async fn the_colours_0006_wrote_become_the_intended_ones() {
    let Some(db) = db().await else { return };
    let owner = db
        .create_account(&NewAccount {
            email: "ana@example.com".into(),
            password: "correct horse battery".into(),
            handle: "ana".into(),
            display_name: "Ana".into(),
        })
        .await
        .unwrap()
        .id();
    db.create_space(&NewSpace { name: "Old".into(), owner }).await.unwrap();
    db.create_space(&NewSpace { name: "Chosen".into(), owner }).await.unwrap();
    // "Old" as 0006 left it; "Chosen" with a colour somebody picked.
    for (space, role, colour) in [("Old", "Admin", 38023100_i64), ("Old", "Moderator", 49075985), ("Chosen", "Admin", 0x123456)] {
        sqlx::query("UPDATE space_roles SET colour = $1 WHERE name = $2 AND space_id = (SELECT id FROM spaces WHERE name = $3)")
            .bind(colour)
            .bind(role)
            .bind(space)
            .execute(db.pool())
            .await
            .unwrap();
    }

    sqlx::raw_sql(include_str!("../migrations/0012_role_colour_fix.sql")).execute(db.pool()).await.unwrap();

    let rows: Vec<(String, String, Option<i64>)> = sqlx::query_as(
        "SELECT s.name, r.name, r.colour FROM space_roles r JOIN spaces s ON s.id = r.space_id ORDER BY s.name, r.name",
    )
    .fetch_all(db.pool())
    .await
    .unwrap();
    let colour = |space: &str, role: &str| rows.iter().find(|(s, r, _)| s == space && r == role).unwrap().2;
    assert_eq!(colour("Old", "Admin"), Some(0xE74C3C));
    assert_eq!(colour("Old", "Moderator"), Some(0x2ECC71));
    assert_eq!(colour("Chosen", "Admin"), Some(0x123456), "a chosen colour is left alone");
    assert_eq!(colour("Chosen", "Moderator"), Some(0x2ECC71));
}
