use laravel::config::Section;

/// The package's settings. Change them in code with `config.section_mut::<CloudDomainsConfig>()`.
#[derive(Clone, Section)]
pub struct CloudDomainsConfig {
    /// A Laravel Cloud API token. Limit it to one environment, and give it only the permissions
    /// `environment.view` and `environment_domain.create`, `.edit` and `.delete`.
    #[env("LARAVEL_CLOUD_API_TOKEN", default = "")]
    pub token: String,

    /// The ID of the environment that serves your customers' domains.
    #[env("LARAVEL_CLOUD_ENVIRONMENT_ID", default = "")]
    pub environment: String,

    /// Hostnames that customers may not add. Use `*.example.com` to reserve every subdomain. The
    /// host of `APP_URL` and every `*.laravel.cloud` host are always reserved.
    pub reserved: Vec<String>,

    /// The queue connection of the package's jobs, if it isn't your default.
    #[env("CLOUD_DOMAINS_QUEUE_CONNECTION")]
    pub queue_connection: Option<String>,

    /// The queue of the package's jobs, if it isn't your default.
    #[env("CLOUD_DOMAINS_QUEUE")]
    pub queue: Option<String>,
}
