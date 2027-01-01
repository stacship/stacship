//! What tests need to know about this project. StacShip's own cloud has another version of this file.

use app::models::Team;

/// Routes that change something and leave no entry, and why.
pub const WITHOUT_ENTRY: &[(&str, &str)] = &[(
    "POST /join/{invitation}",
    "only while sign-up is closed, and `without_limits.rs` looks at its entries",
)];

/// How many of the copies from 12, 8, 4 and 0 days ago stay.
pub const COPIES_OF_12_DAYS: u64 = 4;

/// Nothing is full here.
pub async fn make_room(_team: &Team) -> laravel::Result<()> {
    Ok(())
}

/// The settings that `server:check` also wants on a server that others count on.
pub const COMPLETE: &[(&str, &str)] = &[];
