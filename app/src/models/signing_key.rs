use laravel::crypt::Encrypted;
use laravel::db::Json;
use laravel::model::model;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

/// The public part of a P-256 key, as other servers read it (RFC 7517).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicKey {
    pub kty: String,
    pub crv: String,
    pub x: String,
    pub y: String,
}

/// Signs the access tokens of one project's users.
#[model]
pub struct SigningKey {
    pub id: u64,
    pub project_id: u64,
    /// Names the key in tokens.
    pub name: String,
    /// PKCS #8, as hexadecimal text.
    #[serde(skip)]
    pub private_key: Encrypted<String>,
    pub public_key: Json<PublicKey>,
    /// Published before that, so others know the key when they see it.
    pub signs_from: Timestamp,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
