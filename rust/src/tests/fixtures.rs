use serde::Deserialize;
use serde_json::{Value, json};

use super::fixture;
use crate::cloud::{Action, CloudDomain, Operation, action_for, parse_records};
use crate::hostname::{parse, parse_with};
use crate::lifecycle::state_for;
use crate::{DnsRecord, DomainOptions, HostnameError, Reason, State, WwwRedirect};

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
fn options_that_cover_a_reserved_or_invalid_hostname() {
    #[derive(Deserialize)]
    struct File {
        refused: Refused,
    }
    #[derive(Deserialize)]
    struct Refused {
        reserved: Vec<String>,
        cases: Vec<Case>,
    }
    #[derive(Debug, Deserialize)]
    struct Case {
        hostname: String,
        options: DomainOptions,
        error: Option<String>,
    }
    let Some(file) = fixture::<File>("options.json") else {
        return;
    };

    assert!(!file.refused.cases.is_empty());
    for case in file.refused.cases {
        let expected = match case.error.as_deref() {
            None => Ok(case.hostname.clone()),
            Some("invalid_hostname") => Err(HostnameError::Invalid),
            Some("reserved_hostname") => Err(HostnameError::Reserved),
            Some(code) => panic!("unknown error code {code}"),
        };

        assert_eq!(
            parse_with(&case.hostname, case.options, &file.refused.reserved),
            expected,
            "{case:?}"
        );
    }
}

/// Reads a domain whose names have these hostname statuses.
fn covering(root: &str, www: Option<&str>, wildcard: Option<&str>) -> CloudDomain {
    let name = |status: &str, name: &str| {
        json!({
            "hostname_status": status,
            "ssl_status": "verified",
            "origin_status": "verified",
            "dns_records": {
                "dcv": { "type": "CNAME", "name": "_acme-challenge.example.com", "value": "dcv.example.net" },
                "origin": { "type": "A", "name": name, "value": "203.0.113.10" },
            },
        })
    };
    let mut attributes = name(root, "example.com");
    attributes["www"] = www.map_or(Value::Null, |status| name(status, "www.example.com"));
    attributes["wildcard"] = wildcard.map_or(Value::Null, |status| name(status, "*.example.com"));

    CloudDomain::parse(&json!({ "id": "domain-1", "attributes": attributes })).expect("a domain")
}

#[test]
fn every_requested_name_counts_toward_a_status() {
    let every_name = DomainOptions {
        www_redirect: Some(WwwRedirect::RootToWww),
        wildcard: true,
        ..Default::default()
    };

    for (root, www, wildcard, expected) in [
        ("verified", Some("verified"), Some("verified"), Some("verified")),
        ("verified", Some("pending"), Some("failed"), Some("failed")),
        ("pending", Some("disabled"), Some("verified"), Some("disabled")),
        ("verified", Some("new"), Some("pending"), Some("new")),
        ("verified", Some("verified"), None, None),
        ("verified", None, Some("failed"), Some("failed")),
    ] {
        let domain = covering(root, www, wildcard);
        let [hostname, ssl, _] = domain.statuses(every_name);

        assert_eq!(hostname.as_deref(), expected, "{root}, {www:?}, {wildcard:?}");
        let all_returned = www.is_some() && wildcard.is_some();
        assert_eq!(ssl.as_deref(), all_returned.then_some("verified"));
        // Without the options, the other names don't matter.
        assert_eq!(domain.statuses(DomainOptions::default())[0].as_deref(), Some(root));
    }
}

#[test]
fn a_record_that_several_names_share_is_listed_once() {
    let domain = covering("verified", Some("verified"), Some("verified"));
    let options = DomainOptions {
        www_redirect: Some(WwwRedirect::RootToWww),
        wildcard: true,
        ..Default::default()
    };

    let records = domain.records(options).expect("the records");

    assert_eq!(
        records.iter().map(|record| record.name.as_str()).collect::<Vec<_>>(),
        [
            "_acme-challenge.example.com",
            "example.com",
            "www.example.com",
            "*.example.com"
        ]
    );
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
