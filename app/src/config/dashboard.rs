use laravel::config::Section;

/// Who can open the dashboard. The API for apps and `stacship` don't ask this.
#[derive(Clone, Debug, Section)]
pub struct Dashboard {
    /// `everyone`, `local`, `off`, or addresses and networks with commas. See `services/dashboard_access.rs`.
    #[env("DASHBOARD_ACCESS", default = String::from("everyone"))]
    pub access: String,
}
