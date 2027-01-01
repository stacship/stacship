//! `[buckets]` of `stacship.toml`: where a project's files go, and what each place takes. Policies on `storage.files`
//! decide who.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::deploys::Plan;
use super::plans;
use super::storage_space::in_words;
use crate::errors::{ApiError, ErrorCode};
use crate::models::Project;

const MAX_BUCKETS: usize = 50;
const MAX_TYPES: usize = 50;
/// The most that S3 takes, and copies, in one request.
const LARGEST_FILE: i64 = 5_000_000_000;
/// What a bucket takes when it doesn't say.
const USUAL_FILE: i64 = 50_000_000;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Buckets(BTreeMap<String, Bucket>);

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Bucket {
    /// Whether everyone can read its files, without a key and whatever policies say.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub public: bool,
    /// Such as `10 MB`. 50 MB without it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_size: Option<String>,
    /// Such as `image/png` or `image/*`. Any type when empty.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub types: Vec<String>,
}

impl Bucket {
    /// In bytes.
    pub fn largest(&self) -> i64 {
        self.max_size.as_deref().and_then(bytes).unwrap_or(USUAL_FILE)
    }

    /// Whether it takes files of this type, such as `text/plain; charset=utf-8`.
    pub fn takes(&self, file_type: &str) -> bool {
        let essence = essence(file_type);

        self.types.is_empty()
            || self.types.iter().any(|allowed| match allowed.strip_suffix('*') {
                Some(start) => essence.starts_with(&start.to_ascii_lowercase()),
                None => essence == allowed.to_ascii_lowercase(),
            })
    }
}

impl Buckets {
    pub fn of(project: &Project) -> Self {
        project.buckets.as_deref().cloned().unwrap_or_default()
    }

    pub fn get(&self, name: &str) -> Option<&Bucket> {
        self.0.get(name)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &Bucket)> {
        self.0.iter()
    }

    /// Their names, for a caller that asks for another one.
    pub fn names(&self) -> String {
        self.0.keys().map(String::as_str).collect::<Vec<_>>().join(", ")
    }

    fn check(&self) -> laravel::Result<()> {
        if self.0.len() > MAX_BUCKETS {
            return Err(invalid(
                format!("A project can have {MAX_BUCKETS} buckets at most."),
                "Use folders inside a bucket, such as `invoices/2026/7.pdf`.",
            ));
        }
        for (name, bucket) in &self.0 {
            let is_name = (1..=63).contains(&name.len())
                && name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
                && name
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "-_".contains(c));
            if !is_name {
                return Err(invalid(
                    format!("`{}` isn't a name for a bucket.", name.escape_debug()),
                    "Use up to 63 lower case letters, digits, `-` and `_`, such as `[buckets.photos]`.",
                ));
            }
            let fits = |size: &str| bytes(size).is_some_and(|size| (1..=LARGEST_FILE).contains(&size));
            if !bucket.max_size.as_deref().is_none_or(fits) {
                return Err(invalid(
                    format!("`max_size` of bucket `{name}` isn't a size."),
                    "Use a whole number with KB, MB or GB, such as `max_size = \"10 MB\"`, up to `5 GB`.",
                ));
            }
            if bucket.types.len() > MAX_TYPES || !bucket.types.iter().all(|allowed| is_type_or_group(allowed)) {
                return Err(invalid(
                    format!("`types` of bucket `{name}` has something that isn't a type of file."),
                    "Use up to 50 types such as `application/pdf`, or groups such as `image/*`.",
                ));
            }
        }

        Ok(())
    }
}

/// The type without parameters such as `charset`.
fn essence(file_type: &str) -> String {
    file_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
}

fn is_type_or_group(text: &str) -> bool {
    text.strip_suffix("/*")
        .map_or_else(|| text.len() <= 100 && is_essence(text), is_token)
}

/// Whether it can be sent as `Content-Type`, such as `image/png` or `text/plain; charset=utf-8`.
pub(super) fn is_type(text: &str) -> bool {
    text.len() <= 100 && text.chars().all(|c| c.is_ascii_graphic() || c == ' ') && is_essence(&essence(text))
}

fn is_essence(text: &str) -> bool {
    text.split_once('/')
        .is_some_and(|(group, name)| is_token(group) && is_token(name))
}

fn is_token(text: &str) -> bool {
    !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "!#$&-^_.+".contains(c))
}

/// How many bytes `10 MB` is.
fn bytes(size: &str) -> Option<i64> {
    let size = size.trim();
    let digits = size.find(|c: char| !c.is_ascii_digit())?;
    let unit = match size[digits..].trim().to_ascii_uppercase().as_str() {
        "KB" => 1000,
        "MB" => 1_000_000,
        "GB" => 1_000_000_000,
        _ => return None,
    };

    size[..digits].parse::<i64>().ok()?.checked_mul(unit)
}

fn invalid(message: String, fix: &'static str) -> laravel::Error {
    ApiError::build(ErrorCode::InvalidFiles, message, fix)
}

/// New settings, which take effect after the project's tables did.
#[derive(Default)]
pub(super) struct Change {
    project_id: u64,
    wanted: Option<Buckets>,
    pub plan: Plan,
}

impl Change {
    pub async fn to(project: &Project, wanted: Buckets) -> laravel::Result<Self> {
        wanted.check()?;
        let now = Buckets::of(project);

        Ok(Self {
            project_id: project.id,
            plan: compare(&now, &wanted, plans::limits(project.id).await?.files),
            wanted: (now != wanted).then_some(wanted),
        })
    }

    pub async fn activate(self) -> laravel::Result<()> {
        if let Some(wanted) = self.wanted {
            Project::query()
                .filter(Project::id.eq(self.project_id))
                .update()
                .buckets(wanted)
                .await?;
        }

        Ok(())
    }
}

/// `limit` is what all of the project's files can have together.
fn compare(now: &Buckets, wanted: &Buckets, limit: Option<i64>) -> Plan {
    let mut plan = Plan::default();
    if now != wanted {
        plan.files.push("stacship.toml".into());
    }
    for (name, bucket) in &wanted.0 {
        let old = now.get(name);
        let types = if bucket.types.is_empty() {
            "of any type".into()
        } else {
            format!("of type {}", bucket.types.join(", "))
        };
        let takes = format!("files up to {} {types}", in_words(bucket.largest()));
        match old {
            None => plan.changes.push(format!("Adds bucket {name} for {takes}")),
            Some(old) if old.largest() != bucket.largest() || old.types != bucket.types => {
                plan.changes.push(format!("Bucket {name} now takes {takes}"));
            }
            Some(_) => {}
        }
        match (old.is_some_and(|old| old.public), bucket.public) {
            (false, true) => plan.needs_approval.push(format!(
                "Makes bucket {name} public, so anyone can read every file in it without a key"
            )),
            (true, false) => plan.changes.push(format!("Bucket {name} isn't public any more")),
            _ => {}
        }
        if let Some(limit) = limit.filter(|limit| bucket.largest() > *limit) {
            plan.notes.push(format!(
                "Bucket {name} takes files up to {}, but the whole project can store {}",
                in_words(bucket.largest()),
                in_words(limit)
            ));
        }
    }
    for name in now.0.keys().filter(|name| wanted.get(name).is_none()) {
        plan.changes.push(format!(
            "Removes bucket {name}. Its files stay and still take space, but it takes no new ones"
        ));
    }

    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buckets(toml: &str) -> Buckets {
        serde_json::from_str(toml).unwrap()
    }

    #[test]
    fn sizes_are_read_as_people_write_them() {
        for (size, expected) in [
            ("10 MB", Some(10_000_000)),
            ("10MB", Some(10_000_000)),
            (" 5 gb ", Some(5_000_000_000)),
            ("64 KB", Some(64_000)),
            ("10", None),
            ("1.5 MB", None),
            ("-1 MB", None),
            ("MB", None),
            ("10 MiB", None),
            ("99999999999999999999 GB", None),
            ("9999999999 GB", None),
            ("", None),
        ] {
            assert_eq!(bytes(size), expected, "{size}");
        }
        assert_eq!(Bucket::default().largest(), 50_000_000);
    }

    #[test]
    fn a_bucket_takes_only_its_types() {
        let photos = Bucket {
            types: vec!["image/*".into(), "Application/PDF".into()],
            ..Bucket::default()
        };
        for right in [
            "image/png",
            "IMAGE/PNG",
            "application/pdf",
            "image/svg+xml; charset=utf-8",
        ] {
            assert!(photos.takes(right), "{right}");
        }
        for wrong in [
            "text/html",
            "imagex/png",
            "application/pdfx",
            "text/html; image/png",
            "",
        ] {
            assert!(!photos.takes(wrong), "{wrong}");
        }
        assert!(Bucket::default().takes("text/html"));
        for (text, expected) in [
            ("image/png", true),
            ("text/plain; charset=utf-8", true),
            ("image", false),
            ("image/", false),
            ("image/p ng", false),
            ("image/*", false),
            ("image/png\r\nx-other: 1", false),
            ("bild/größe", false),
        ] {
            assert_eq!(is_type(text), expected, "{text}");
        }
    }

    #[test]
    fn mistakes_in_settings_are_refused() {
        let check = |json: &str| buckets(json).check().is_ok();
        assert!(check(
            r#"{"photos": {"max_size": "5 GB", "types": ["image/*"]}, "a-b_2": {}}"#
        ));
        for wrong in [
            r#"{"Photos": {}}"#,
            r#"{"../a": {}}"#,
            r#"{"": {}}"#,
            r#"{"-a": {}}"#,
            r#"{"a": {"max_size": "6 GB"}}"#,
            r#"{"a": {"max_size": "0 MB"}}"#,
            r#"{"a": {"max_size": "large"}}"#,
            r#"{"a": {"types": ["*"]}}"#,
            r#"{"a": {"types": ["*/*"]}}"#,
            r#"{"a": {"types": ["png"]}}"#,
        ] {
            assert!(!check(wrong), "{wrong}");
        }
        let many: BTreeMap<_, _> = (0..51).map(|n| (format!("b{n}"), Bucket::default())).collect();
        assert!(Buckets(many).check().is_err());
        assert!(serde_json::from_str::<Buckets>(r#"{"a": {"size": "1 MB"}}"#).is_err());
    }

    #[test]
    fn only_opening_a_bucket_to_everyone_needs_approval() {
        let (none, closed) = (Buckets::default(), buckets(r#"{"photos": {"types": ["image/*"]}}"#));
        let open = buckets(r#"{"photos": {"types": ["image/*"], "public": true}}"#);

        let added = compare(&none, &closed, None);
        assert_eq!(
            added.changes,
            ["Adds bucket photos for files up to 50 MB of type image/*"]
        );
        assert!(added.needs_approval.is_empty());
        for from in [&none, &closed] {
            assert_eq!(compare(from, &open, None).needs_approval.len(), 1);
        }
        assert_eq!(compare(&open, &open, None), Plan::default());
        assert_eq!(
            compare(&open, &closed, None).changes,
            ["Bucket photos isn't public any more"]
        );
        assert!(compare(&closed, &none, None).changes[0].starts_with("Removes bucket photos."));
        assert_eq!(
            compare(
                &none,
                &buckets(r#"{"films": {"max_size": "2 GB"}}"#),
                Some(1_000_000_000)
            )
            .notes
            .len(),
            1
        );
    }
}
