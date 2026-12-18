//! Knowledge about kinds of desktop applications, kept as plain data.
//!
//! - [`file_manager`]: file-manager profiles (window classes, `.desktop`
//!   ids, how to open a folder, which keys delete), the folder rules of
//!   `browse`, and the generic fallback for any `Categories=FileManager` app.

pub mod file_manager;
