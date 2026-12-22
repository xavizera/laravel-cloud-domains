use serde::Deserialize;
use serde_json::Value;

use super::fixture;
use crate::cloud::{Action, Operation, action_for, parse_records};
use crate::hostname::parse;
use crate::lifecycle::state_for;
use crate::{DnsRecord, HostnameError, Reason, State};

#[derive(Deserialize)]
struct Cases<T> {
    cases: Vec<T>,
}

#[test]
fn hostnames() {
    #[derive(Deserialize)]
    struct File {
        reserved: Vec<String>,
        cases: Vec<Case>,
    }
    #[derive(Deserialize)]
    struct Case {
        input: String,
        normalized: Option<String>,
        error: Option<String>,
    }
    let Some(file) = fixture::<File>("hostnames.json") else {
        return;
    };

    assert!(!file.cases.is_empty());
    for case in file.cases {
        let expected = match case.error.as_deref() {
            None => Ok(case.normalized.expect("a normalized hostname")),
            Some("invalid_hostname") => Err(HostnameError::Invalid),
            Some("reserved_hostname") => Err(HostnameError::Reserved),
            Some(code) => panic!("unknown error code {code}"),
        };

        assert_eq!(parse(&case.input, &file.reserved), expected, "{:?}", case.input);
    }
}

#[test]
fn statuses() {
    #[derive(Debug, Deserialize)]
    struct Case {
        hostname_status: Option<String>,
        ssl_status: Option<String>,
        origin_status: Option<String>,
        state: State,
        reason: Option<Reason>,
    }
    let Some(file) = fixture::<Cases<Case>>("statuses.json") else {
        return;
    };

    assert!(!file.cases.is_empty());
    for case in file.cases {
        let got = state_for(
            case.hostname_status.as_deref(),
            case.ssl_status.as_deref(),
            case.origin_status.as_deref(),
        );

        assert_eq!(got, (case.state, case.reason), "{case:?}");
    }
}

#[test]
fn errors() {
    #[derive(Debug, Deserialize)]
    struct Case {
        operation: String,
        status: Value,
        code: Option<String>,
        field: Option<String>,
        action: String,
    }
    let Some(file) = fixture::<Cases<Case>>("errors.json") else {
        return;
    };

    assert!(!file.cases.is_empty());
    for case in file.cases {
        let operation = match case.operation.as_str() {
            "create" => Operation::Create,
            "list" => Operation::List,
            "get" => Operation::Get,
            "verify" => Operation::Verify,
            "delete" => Operation::Delete,
            name => panic!("unknown operation {name}"),
        };
        let action = match case.action.as_str() {
            "retry" => Action::Retry,
            "retry_limited" => Action::RetryLimited,
            "find" => Action::Find,
            "confirm_missing" => Action::ConfirmMissing,
            "operator" => Action::Operator,
            "ignore" => Action::Ignore,
            name => panic!("unknown action {name}"),
        };
        let status = case.status.as_u64().map(|status| status.try_into().expect("a status"));

        assert_eq!(
            action_for(
                operation,
                status,
                case.code.as_deref().unwrap_or_default(),
                case.field.as_deref() == Some("name"),
            ),
            action,
            "{case:?}"
        );
    }
}

#[test]
fn dns_records() {
    #[derive(Deserialize)]
    struct Case {
        name: String,
        input: Value,
        output: Vec<DnsRecord>,
    }
    let Some(file) = fixture::<Cases<Case>>("dns-records.json") else {
        return;
    };

    assert!(!file.cases.is_empty());
    for case in file.cases {
        assert_eq!(parse_records(&case.input), case.output, "{}", case.name);
    }
}
