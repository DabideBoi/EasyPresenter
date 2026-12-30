pub mod files;
pub mod words;
pub mod saved;
pub mod music;
pub mod hymns;
pub mod media;
pub mod auth;
pub mod books;
pub mod import;
pub mod library;
pub mod live;
pub mod plan;
pub mod platform;
pub mod reference;
pub mod search;
pub mod server;
pub mod stage;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
