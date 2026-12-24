use laravel::console::{Console, command};
use laravel::container::Inject;

use crate::cloud::{Action, Outcome};
use crate::lifecycle::CloudDomains;
use crate::{Domain, OperatorError, State};

/// Queue the custom domain checks that are due.
#[command("cloud-domains:sync")]
async fn sync(domains: Inject<CloudDomains>) -> laravel::Result<()> {
    domains.dispatch_due().await?;

    Ok(())
}

/// Remove the custom domains whose setup failed and that never connected.
#[command("cloud-domains:prune")]
async fn prune(
    /// Days without a change before a domain is removed.
    #[arg(long, default_value = "7", allow_hyphen_values = true)]
    days: String,
    domains: Inject<CloudDomains>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let Some(days) = days.parse().ok().filter(|days| (1..=3650).contains(days)) else {
        console.error("--days must be a whole number from 1 to 3650.");

        return Ok(1);
    };

    let removed = domains.prune(days).await?;
    let noun = if removed == 1 { "domain" } else { "domains" };
    console.info(format!("Removed {removed} {noun}."));

    Ok(0)
}

/// Show the state of your custom domains, and the problems that you need to fix.
#[command("cloud-domains:status")]
async fn status(domains: Inject<CloudDomains>, console: &mut Console) -> laravel::Result<u8> {
    let config = &domains.config;
    let missing_token = config.token.trim().is_empty();
    let missing_environment = config.environment.trim().is_empty();
    let answer = if missing_token || missing_environment {
        None
    } else {
        Some(domains.cloud.list(&config.environment).await)
    };
    let problem = answer.as_ref().and_then(Outcome::operator_error);
    let connection = match (&answer, problem) {
        (None, _) => "Not checked",
        (_, Some(problem)) => explain(problem),
        (Some(answer), None) if answer.action == Action::Ok => "Connected",
        _ => "No answer. Try again later.",
    };

    let mut rows = vec![
        [
            "API token".to_owned(),
            if missing_token { "Missing" } else { "Set" }.to_owned(),
        ],
        [
            "Environment".to_owned(),
            if missing_environment {
                "Missing"
            } else {
                &config.environment
            }
            .to_owned(),
        ],
        ["Laravel Cloud".to_owned(), connection.to_owned()],
    ];
    for state in State::ALL {
        let count = Domain::query().filter(Domain::state.eq(state)).count().await?;
        rows.push([name(state).to_owned(), count.to_string()]);
    }
    console.table(["Custom domains", ""], rows);

    let problems = Domain::query().filter(Domain::operator_error.is_not_null());
    let total = problems.count().await?;
    if total == 0 {
        return Ok(u8::from(answer.is_none() || problem.is_some()));
    }

    let domains = problems.order_by(Domain::created_at.asc()).limit(50).get().await?;
    console.table(
        ["Domain", "Problem"],
        domains
            .iter()
            .map(|domain| [domain.hostname.as_str(), domain.operator_error.map_or("", explain)]),
    );
    let noun = if total == 1 { "domain" } else { "domains" };
    console.error(format!("{total} {noun} can't continue until you fix a problem"));

    Ok(1)
}

const fn name(state: State) -> &'static str {
    match state {
        State::Provisioning => "Provisioning",
        State::PreVerifying => "Pre verifying",
        State::PreVerified => "Pre verified",
        State::PendingDns => "Pending dns",
        State::PendingTls => "Pending tls",
        State::Active => "Active",
        State::NeedsAttention => "Needs attention",
        State::Removing => "Removing",
    }
}

const fn explain(problem: OperatorError) -> &'static str {
    match problem {
        OperatorError::Unauthorized => {
            "Laravel Cloud refused the request. Check the token's expiry and permissions, and your organization's billing."
        }
        OperatorError::EnvironmentUnavailable => "The token can't reach the environment.",
        OperatorError::EnvironmentMismatch => {
            "This domain belongs to another environment than the one your application uses."
        }
        OperatorError::RequestRejected => {
            "Laravel Cloud rejected the request. Update this package, or report the problem."
        }
        OperatorError::PaginationLimitExceeded => {
            "The domain list exceeds 100 pages. Check the number of domains in this environment or report the problem."
        }
        OperatorError::CreateUnconfirmed => {
            "Laravel Cloud has this domain, but it may not be ours. If nothing else uses it, delete it there."
        }
    }
}
