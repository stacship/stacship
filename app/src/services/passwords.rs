//! Hashes and checks the passwords of customers' users, with argon2id.
//!
//! A hash needs 19 MB while it's made. So only two are made at a time and the others wait, and the memory goes straight
//! back to the system instead of staying with the allocator. See `docs/06-findings.md`.

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use argon2::password_hash::phc::{Output, ParamsString, PasswordHash, Salt};
use argon2::{Argon2, Block, Params};
use laravel::task;
use memmap2::MmapMut;
use tokio::sync::Semaphore;
use tokio::time::timeout;

use crate::errors::{ApiError, ErrorCode};

pub const MIN_LENGTH: usize = 8;
pub const MAX_LENGTH: usize = 200;

/// How long someone waits for their turn. Capacity is about 100 a second, so only an attack makes it this long.
const PATIENCE: Duration = Duration::from_secs(10);

static TURNS: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(2)));

pub fn check_length(password: &str) -> laravel::Result<()> {
    if (MIN_LENGTH..=MAX_LENGTH).contains(&password.chars().count()) {
        return Ok(());
    }

    Err(ApiError::build(
        ErrorCode::InvalidBody,
        format!("A password has {MIN_LENGTH} to {MAX_LENGTH} characters."),
        "Ask the person for another one.",
    ))
}

/// The hash as text, with its salt and settings.
pub async fn hash(password: &str) -> laravel::Result<String> {
    let password = password.to_owned();

    in_turn(move || {
        let (argon, salt) = (Argon2::default(), Salt::generate());
        let hash = PasswordHash {
            algorithm: argon2::ARGON2ID_IDENT,
            version: Some(argon2::Version::default().into()),
            params: ParamsString::try_from(argon.params())?,
            hash: Some(compute(&argon, &password, &salt)?),
            salt: Some(salt),
        };

        Ok(hash.to_string())
    })
    .await
}

/// Whether `password` has this hash. Without a hash the answer is no, and takes as long.
pub async fn verify(password: &str, hash: Option<&str>) -> laravel::Result<bool> {
    // One that is too long can't be right, and shouldn't cost more than others...
    let password = if password.chars().count() > MAX_LENGTH {
        String::new()
    } else {
        password.to_owned()
    };
    let hash = hash.map(str::to_owned);

    in_turn(move || {
        let Some(hash) = hash else {
            compute(&Argon2::default(), &password, &Salt::generate())?;
            return Ok(false);
        };
        let hash = PasswordHash::new(&hash)?;
        let (Some(salt), Some(expected)) = (&hash.salt, &hash.hash) else {
            return Err(laravel::Error::msg("a saved password hash is incomplete"));
        };
        let argon = Argon2::new(
            argon2::Algorithm::try_from(hash.algorithm.as_str())?,
            hash.version
                .map(argon2::Version::try_from)
                .transpose()?
                .unwrap_or_default(),
            Params::try_from(&hash)?,
        );

        // Compares in constant time...
        Ok(compute(&argon, &password, salt)? == *expected)
    })
    .await
}

async fn in_turn<T: Send + 'static>(work: impl FnOnce() -> laravel::Result<T> + Send + 'static) -> laravel::Result<T> {
    let Ok(turn) = timeout(PATIENCE, Arc::clone(&TURNS).acquire_owned()).await else {
        return Err(ApiError::build(
            ErrorCode::ProjectBusy,
            "Too many people are signing in at once.",
            "Try again in a moment.",
        ));
    };
    let turn = turn?;

    task::spawn_blocking(move || {
        // Kept until the work is done, also when nobody waits for it any more...
        let _turn = turn;
        work()
    })
    .await?
}

fn compute(argon: &Argon2<'_>, password: &str, salt: &Salt) -> laravel::Result<Output> {
    let mut pages = MmapMut::map_anon(argon.params().block_count() * size_of::<Block>())?;
    // SAFETY: a block is only numbers, so zeroed pages are valid ones, and pages are aligned for more than a block.
    let (before, memory, after) = unsafe { pages.align_to_mut::<Block>() };
    if !before.is_empty() || !after.is_empty() {
        return Err(laravel::Error::msg("the memory for a hash isn't aligned"));
    }
    let length = argon.params().output_len().unwrap_or(Params::DEFAULT_OUTPUT_LEN);
    let mut hash = vec![0; length];
    argon.hash_password_into_with_memory(password.as_bytes(), salt.as_ref(), &mut hash, memory)?;

    Ok(Output::new(&hash)?)
}
