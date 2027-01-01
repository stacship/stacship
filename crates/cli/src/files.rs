//! The project's files. They go straight between this computer and the storage.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::actions::Context;
use crate::problem::Problem;
use crate::server::{encode, with_query};

#[derive(Debug, Default)]
pub struct Page {
    pub prefix: Option<String>,
    /// Only paths after this one, which is `next` of the page before.
    pub after: Option<String>,
    pub limit: Option<u32>,
}

/// A file on this computer that goes into a bucket.
#[derive(Debug)]
pub struct NewFile<'a> {
    pub from: &'a Path,
    pub bucket: &'a str,
    pub path: &'a str,
    /// Taken from the ending of its name without this.
    pub kind: Option<&'a str>,
    /// Whether it may replace a file that is there.
    pub replace: bool,
}

impl Context {
    /// The buckets with what is in them, and the project's space.
    pub fn list_buckets(&self) -> Result<Value, Problem> {
        self.with_key(|server, key| server.get("/storage", key))
    }

    pub fn list_files(&self, bucket: &str, page: &Page) -> Result<Value, Problem> {
        let path = with_query(
            &bucket_path(bucket)?,
            &[
                ("prefix", page.prefix.clone()),
                ("after", page.after.clone()),
                ("limit", page.limit.map(|limit| limit.to_string())),
            ],
        );

        self.with_key(|server, key| server.get(&path, key))
    }

    /// One file, with an address of its content.
    pub fn file(&self, bucket: &str, path: &str) -> Result<Value, Problem> {
        let path = file_path(bucket, path)?;

        self.with_key(|server, key| server.get(&path, key))
    }

    pub fn delete_file(&self, bucket: &str, path: &str) -> Result<Value, Problem> {
        let path = file_path(bucket, path)?;

        self.with_key(|server, key| server.delete(&path, key))
    }

    pub fn upload(&self, new: &NewFile) -> Result<Value, Problem> {
        let bucket = bucket_path(new.bucket)?;
        let problem = |error| Problem::file(new.from, error);
        let file = fs::File::open(new.from).map_err(problem)?;
        let about = file.metadata().map_err(problem)?;
        if !about.is_file() {
            return Err(Problem::file(new.from, "it isn't a file"));
        }
        let body = json!({
            "path": new.path,
            "size": about.len(),
            "type": new.kind.unwrap_or_else(|| kind_of(new.from)),
            "replace": new.replace,
        });

        self.with_key(|server, key| {
            let upload = server.post(&bucket, Some(key), &body)?;
            server.send_file(&upload, &file)?;
            let id = encode(upload["id"].as_str().unwrap_or_default());

            server.post(&format!("/uploads/{id}"), Some(key), &json!({}))
        })
    }

    /// Save a file's content as `to`, which mustn't be there yet unless it's replaced.
    pub fn download(&self, bucket: &str, path: &str, to: &Path, replace: bool) -> Result<Value, Problem> {
        // Checked again below, but this asks for nothing in vain...
        if !replace && to.symlink_metadata().is_ok() {
            return Err(exists(to));
        }
        let mut file = self.file(bucket, path)?;
        let Some(address) = file["url"].as_str() else {
            return Err(Problem::new(
                "not_found",
                "The content of this file is gone.",
                "Delete the file, or upload it again and replace it.",
            ));
        };

        // One that is replaced stays whole until the new one is...
        let mut name = to.file_name().unwrap_or_default().to_owned();
        name.push(format!(".{}.part", std::process::id()));
        let target = if replace { to.with_file_name(name) } else { to.into() };
        let mut content = self.server()?.open_file(address)?;
        let mut saved = fs::File::create_new(&target).map_err(|error| match error.kind() {
            io::ErrorKind::AlreadyExists => exists(&target),
            _ => Problem::file(&target, error),
        })?;
        let done =
            io::copy(&mut content, &mut saved).and_then(|_| if replace { fs::rename(&target, to) } else { Ok(()) });
        if let Err(error) = done {
            let _ = fs::remove_file(&target);
            return Err(Problem::file(to, error));
        }
        if let Some(file) = file.as_object_mut() {
            file.shift_remove("url");
            file.shift_remove("url_expires_at");
        }
        file["saved_as"] = json!(to.display().to_string());

        Ok(file)
    }

    /// A file for a tool, which only reaches the project's folder. Links could lead out of it.
    pub fn inside_for_tool(&self, name: &str) -> Result<PathBuf, Problem> {
        let path = self.inside(name)?;
        // The file and folders above it may not exist yet...
        let exists = |path: &&Path| path.symlink_metadata().is_ok();
        let closest = path.ancestors().find(exists).unwrap_or(&self.dir);
        let real = fs::canonicalize(closest).map_err(|error| Problem::file(closest, error))?;
        if !real.starts_with(&self.dir) {
            return Err(Problem::new(
                "file_outside",
                format!("`{name}` leads out of the project's folder."),
                "Use a file that is really in it.",
            ));
        }

        Ok(path)
    }
}

/// `photos/trips/beach.jpg` as bucket and path. The path is `None` for `photos` alone.
pub fn split(place: &str) -> (&str, Option<&str>) {
    match place.split_once('/') {
        Some((bucket, path)) if !path.is_empty() => (bucket, Some(path)),
        Some((bucket, _)) => (bucket, None),
        None => (place, None),
    }
}

fn exists(path: &Path) -> Problem {
    Problem::new(
        "file_exists",
        format!("{} is there already.", path.display()),
        "Choose another name, or say that it may be replaced.",
    )
}

fn bucket_path(bucket: &str) -> Result<String, Problem> {
    let fits = !bucket.is_empty()
        && bucket
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte));
    if !fits {
        return Err(Problem::new(
            "invalid_name",
            format!("`{bucket}` isn't a bucket's name."),
            "`stacship files` lists the buckets.",
        ));
    }

    Ok(format!("/storage/{bucket}"))
}

fn file_path(bucket: &str, path: &str) -> Result<String, Problem> {
    let parts: Vec<_> = path.split('/').collect();
    // These would make it another address of the API...
    if parts.iter().any(|part| ["", ".", ".."].contains(part)) {
        return Err(Problem::new(
            "invalid_path",
            format!("`{path}` isn't a file's path."),
            "Use one such as `trips/beach.jpg`, without a slash at the start or end, empty parts, `.` and `..`.",
        ));
    }
    let parts: Vec<_> = parts.into_iter().map(encode).collect();

    Ok(format!("{}/{}", bucket_path(bucket)?, parts.join("/")))
}

fn kind_of(path: &Path) -> &'static str {
    let ending = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();

    match ending.as_str() {
        "avif" => "image/avif",
        "gif" => "image/gif",
        "heic" => "image/heic",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "mov" => "video/quicktime",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "csv" => "text/csv",
        "html" => "text/html",
        "md" => "text/markdown",
        "txt" => "text/plain",
        "json" => "application/json",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_never_becomes_another_address() {
        assert_eq!(
            file_path("photos", "trips/ä b?#.jpg").unwrap(),
            "/storage/photos/trips/%C3%A4%20b%3F%23.jpg"
        );
        for (bucket, path) in [
            ("photos", "../../auth/users"),
            ("photos", "a//b"),
            ("photos", ""),
            ("photos", "a/./b"),
            ("..", "a"),
            ("a/b", "a"),
            ("", "a"),
        ] {
            assert!(file_path(bucket, path).is_err(), "{bucket} {path}");
        }
    }

    #[test]
    fn a_place_is_a_bucket_and_maybe_a_path() {
        assert_eq!(split("photos"), ("photos", None));
        assert_eq!(split("photos/"), ("photos", None));
        assert_eq!(split("photos/a/b.png"), ("photos", Some("a/b.png")));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_does_not_let_a_tool_out_of_the_folder() {
        let dir = std::env::temp_dir().join(format!("stacship-links-{}", std::process::id()));
        fs::create_dir_all(dir.join("web")).unwrap();
        fs::write(dir.join("web/a.png"), "").unwrap();
        std::os::unix::fs::symlink("/etc", dir.join("out")).unwrap();
        std::os::unix::fs::symlink("/etc/hosts", dir.join("hosts")).unwrap();
        let context = Context::new(dir.clone()).unwrap();

        for right in ["web/a.png", "web/new.png", "new/folder/a.png"] {
            assert!(context.inside_for_tool(right).is_ok(), "{right}");
        }
        for wrong in ["out/hosts", "out/new", "out/new/folder/a.png", "hosts", "../a"] {
            assert!(context.inside_for_tool(wrong).is_err(), "{wrong}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}
