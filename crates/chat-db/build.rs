// `sqlx::migrate!` embeds the migration files at compile time, and cargo does not watch that directory by itself: without
// this a build that only adds a migration reuses the old binary and silently leaves it out.
fn main() {
    println!("cargo:rerun-if-changed=migrations");
}
