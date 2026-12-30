pub mod auth;
pub mod books;
pub mod import;
pub mod library;
pub mod live;
pub mod platform;
pub mod reference;
pub mod search;
pub mod server;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
