pub mod audio;
pub mod classification;
pub mod device_monitor;
pub mod devices;
pub mod embedding_models;
pub mod embeddings;
pub mod jobs;
pub mod library;
pub mod meeting_paths;
pub mod models;
pub mod naming;
pub mod organization;
pub mod policy;
pub mod preprocess;
pub mod profiles;
pub mod project_jobs;
pub mod project_schema;
pub mod projects;
pub mod queue;
pub mod retention;
pub mod timeline;
pub mod vad;

// Access to simple status/control values must remain available for stop and cleanup.
// Database transactions take a separate, fallible lock.
pub fn control_lock<T>(value: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    value
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
