//! Contract tests of the client schema against the fixtures in `contracts/client`.

use std::collections::BTreeSet;
use std::fmt::Debug;
use std::fs;
use std::path::PathBuf;

use overclock_protocol::client::{
    Authenticate, Cancel, ErrorCode, HelloResult, Operation, OperationResult, Outcome,
    RequestEnvelope, RequestError, ResponseEnvelope, RetryAfterMillis, Subscribe, SubscribeResult,
    Unsubscribe, Update, UpdateEnvelope, VERSION,
};
use overclock_protocol::ids::{
    EngineInstanceId, Feature, GrantId, InvalidTextError, RequestId, Secret, SubscriptionId,
    TargetId, TopicName, UnknownCode, WorkspaceId,
};
use overclock_protocol::message::{DecodeError, Envelope, decode, encode};
use overclock_protocol::sequence::Sequence;
use overclock_protocol::units::{MAX_JSON_INTEGER, RelativeMicros, TimeoutMillis};
use overclock_protocol::version::Capabilities;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Stands for the payload of a topic. No real topic exists yet.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Rows {
    /// Any text.
    rows: Vec<String>,
}

/// The updates in the fixtures.
type TestUpdate = UpdateEnvelope<Rows, Rows>;

/// Returns a path in `contracts/client`.
fn fixture_path(path: &str) -> PathBuf {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../contracts/client");
    PathBuf::from(root).join(path)
}

/// Returns the content of a fixture.
fn read(path: &str) -> Vec<u8> {
    fs::read(fixture_path(path)).unwrap_or_else(|error| panic!("{path}: {error}"))
}

/// Returns the names of the files and directories in a directory.
fn list(directory: &str) -> BTreeSet<String> {
    fs::read_dir(fixture_path(directory))
        .unwrap_or_else(|error| panic!("{directory}: {error}"))
        .map(|entry| entry.expect("the directory must be readable").file_name())
        .map(|name| name.into_string().expect("a fixture name must be UTF-8"))
        .collect()
}

/// Fails when `directory` has an entry that is not in `names`, or the reverse.
fn assert_covered<'a>(directory: &str, names: impl IntoIterator<Item = &'a str>) {
    let covered: BTreeSet<String> = names.into_iter().map(str::to_owned).collect();
    assert_eq!(list(directory), covered, "fixtures and tests: {directory}");
}

/// Checks fixture → message → the same JSON, for each file in `directory`.
fn assert_golden<E: Envelope + Debug + PartialEq>(directory: &str, cases: &[(&str, E)]) {
    assert_covered(directory, cases.iter().map(|(name, _)| *name));
    for (name, expected) in cases {
        let fixture = read(&format!("{directory}/{name}"));

        let decoded: E = decode(&fixture).unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(&decoded, expected, "{name}");

        let encoded = encode(&decoded).expect("a decoded message must be valid");
        assert_eq!(json(&encoded), json(&fixture), "{name}");
    }
}

/// Parses a payload without the checks of the protocol.
fn json(payload: &[u8]) -> Value {
    serde_json::from_slice(payload).expect("the payload must be JSON")
}

/// Wraps a valid request ID.
fn request_id(text: &str) -> RequestId {
    RequestId::new(text).expect("the test ID must be valid")
}

/// Returns the capabilities in both hello fixtures.
fn capabilities() -> Capabilities {
    let features: Result<_, InvalidTextError> =
        ["paging", "traces"].into_iter().map(Feature::new).collect();
    Capabilities {
        version: VERSION,
        features: features.expect("the test features must be valid"),
    }
}

/// Returns the message in `requests/hello.json`.
fn hello_request() -> RequestEnvelope {
    RequestEnvelope {
        request_id: request_id("r-1"),
        timeout_ms: TimeoutMillis::new(5000).unwrap(),
        operation: Operation::Hello(capabilities()),
    }
}

/// The secret in the fixtures.
const SECRET: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// Returns a request with the ID and the timeout of the fixtures.
fn request(operation: Operation) -> RequestEnvelope {
    RequestEnvelope {
        operation,
        ..hello_request()
    }
}

/// Returns a request with the secret of the fixtures.
fn authenticate_request(grant_id: Option<&str>) -> RequestEnvelope {
    request(Operation::Authenticate(Authenticate {
        secret: Secret::new(SECRET).unwrap(),
        grant_id: grant_id.map(|id| GrantId::new(id).unwrap()),
    }))
}

/// Returns a request for a topic in the workspace of the fixtures.
fn subscribe_request(topic: &str, target_id: Option<&str>) -> RequestEnvelope {
    request(Operation::Subscribe(Subscribe {
        topic: TopicName::new(topic).unwrap(),
        workspace_id: WorkspaceId::new("w-1").unwrap(),
        target_id: target_id.map(|id| TargetId::new(id).unwrap()),
    }))
}

/// Returns a response with a result.
fn result_response(result: OperationResult) -> ResponseEnvelope {
    ResponseEnvelope {
        request_id: request_id("r-1"),
        outcome: Outcome::Result(result),
    }
}

/// Returns the message in `responses/hello.json`.
fn hello_response() -> ResponseEnvelope {
    result_response(OperationResult::Hello(HelloResult {
        engine_instance_id: EngineInstanceId::new("engine_7").unwrap(),
        capabilities: capabilities(),
    }))
}

/// Returns a response with an error.
fn error_response(code: ErrorCode, message: &str, retry_after_ms: Option<u64>) -> ResponseEnvelope {
    ResponseEnvelope {
        request_id: request_id("r-1"),
        outcome: Outcome::Error(RequestError {
            code,
            message: message.to_owned(),
            retry_after_ms: retry_after_ms.map(|millis| RetryAfterMillis::new(millis).unwrap()),
        }),
    }
}

/// Decodes a payload that the schema `E` must refuse.
fn refuse<E: Envelope + Debug>(payload: &[u8]) -> DecodeError {
    decode::<E>(payload).expect_err("the fixture must be refused")
}

#[test]
fn golden_requests_round_trip() {
    let cancel = RequestEnvelope {
        request_id: request_id("r-2"),
        operation: Operation::Cancel(Cancel {
            request_id: request_id("r-1"),
        }),
        ..hello_request()
    };
    let unsubscribe = request(Operation::Unsubscribe(Unsubscribe {
        subscription_id: SubscriptionId::new("s-1").unwrap(),
    }));
    assert_golden(
        "requests",
        &[
            ("hello.json", hello_request()),
            ("authenticate.json", authenticate_request(None)),
            (
                "authenticate_grant.json",
                authenticate_request(Some("grant_shop_reader")),
            ),
            ("subscribe.json", subscribe_request("target_list", None)),
            (
                "subscribe_target.json",
                subscribe_request("live_counters", Some("t-1")),
            ),
            ("unsubscribe.json", unsubscribe),
            ("cancel.json", cancel),
        ],
    );
}

#[test]
fn golden_responses_round_trip() {
    let cancel = ResponseEnvelope {
        request_id: request_id("r-2"),
        outcome: Outcome::Result(OperationResult::Cancel),
    };
    let subscribe = result_response(OperationResult::Subscribe(SubscribeResult {
        subscription_id: SubscriptionId::new("s-1").unwrap(),
    }));
    let not_found = error_response(
        ErrorCode::NotFound,
        "The capture “Größe” does not exist.",
        None,
    );
    let overloaded = error_response(
        ErrorCode::Overloaded,
        "Two captures already run.",
        Some(1500),
    );
    let unknown = error_response(
        ErrorCode::Unknown(UnknownCode::new("added_later").unwrap()),
        "A later minor version has this code.",
        None,
    );
    assert_golden(
        "responses",
        &[
            ("hello.json", hello_response()),
            (
                "authenticate.json",
                result_response(OperationResult::Authenticate),
            ),
            ("subscribe.json", subscribe),
            (
                "unsubscribe.json",
                result_response(OperationResult::Unsubscribe),
            ),
            ("cancel.json", cancel),
            ("error.json", not_found),
            ("error_retry.json", overloaded),
            ("error_unknown_code.json", unknown),
        ],
    );
}

#[test]
fn golden_updates_round_trip() {
    let rows = |rows: &[&str]| Rows {
        rows: rows.iter().map(|row| (*row).to_owned()).collect(),
    };
    let update = |sequence, update| TestUpdate {
        subscription_id: SubscriptionId::new("s-1").unwrap(),
        sequence: Sequence::new(sequence).unwrap(),
        update,
    };
    let state = rows(&["a", "b"]);
    let changes = rows(&["c"]);
    assert_golden(
        "updates",
        &[
            ("snapshot.json", update(1, Update::Snapshot { state })),
            ("delta.json", update(2, Update::Delta { changes })),
            ("gap.json", update(3, Update::Gap)),
        ],
    );
}

#[test]
fn tolerated_messages_decode() {
    let unknown_field = "request_unknown_field.json";
    let null_grant = "request_null_grant.json";
    let null_error = "response_null_error.json";
    assert_covered("tolerated", [unknown_field, null_grant, null_error]);

    let request = decode(&read(&format!("tolerated/{unknown_field}")));
    assert_eq!(request, Ok(hello_request()));
    let request = decode(&read(&format!("tolerated/{null_grant}")));
    assert_eq!(request, Ok(authenticate_request(None)));
    let response = decode(&read(&format!("tolerated/{null_error}")));
    assert_eq!(response, Ok(hello_response()));
}

#[test]
fn rejected_messages_fail_in_the_category_of_their_directory() {
    for category in list("rejected") {
        for name in list(&format!("rejected/{category}")) {
            let payload = read(&format!("rejected/{category}/{name}"));

            // The start of the file name selects the decoder.
            let error = match name.split('_').next() {
                Some("request") => refuse::<RequestEnvelope>(&payload),
                Some("response") => refuse::<ResponseEnvelope>(&payload),
                Some("update") => refuse::<TestUpdate>(&payload),
                _ => panic!("no decoder for {category}/{name}"),
            };

            assert_eq!(error.reason.category(), category, "{name}: {error}");
        }
    }
}

#[test]
fn no_fixture_is_outside_the_tested_directories() {
    let directories = ["requests", "responses", "updates", "tolerated", "rejected"];
    assert_covered("", directories.into_iter().chain(["README.md"]));

    // Git does not keep an empty directory, so a category in this list has a fixture.
    let categories = [
        "malformed_json",
        "invalid_header",
        "wrong_schema",
        "unsupported_major",
        "unknown_type",
        "invalid_body",
    ];
    assert_covered("rejected", categories);
}

#[test]
fn a_refused_request_still_has_its_id() {
    for path in [
        "rejected/unsupported_major/request_new_body.json",
        "rejected/unknown_type/request_operation.json",
        "rejected/invalid_body/request_no_timeout.json",
    ] {
        let error = refuse::<RequestEnvelope>(&read(path));

        assert_eq!(error.request_id, Some(request_id("r-1")), "{path}");
    }
}

#[test]
fn no_text_for_a_person_shows_a_secret() {
    // The fixtures with a refused secret have the first part of this one, also in upper case.
    let canary = &SECRET[..8];
    let assert_hidden = |text: String| {
        let hidden = !text.to_lowercase().contains(canary);
        assert!(hidden, "the text shows the secret: {text}");
    };

    let request = authenticate_request(None);
    // `{:#?}` is a separate layout of the same `Debug` code.
    assert_hidden(format!("{request:?} {request:#?}"));

    for name in ["request_secret_short", "request_secret_upper_case"] {
        let payload = read(&format!("rejected/invalid_body/{name}.json"));
        assert!(json(&payload).to_string().to_lowercase().contains(canary));
        let error = refuse::<RequestEnvelope>(&payload);
        assert_hidden(format!("{error} {error:?}"));
    }
}

#[test]
fn error_codes_have_stable_text() {
    let codes = [
        (ErrorCode::IncompatibleVersion, "incompatible_version"),
        (ErrorCode::UnknownOperation, "unknown_operation"),
        (ErrorCode::InvalidRequest, "invalid_request"),
        (ErrorCode::DeadlineExceeded, "deadline_exceeded"),
        (ErrorCode::Cancelled, "cancelled"),
        (ErrorCode::Overloaded, "overloaded"),
        (ErrorCode::Unauthorized, "unauthorized"),
        (ErrorCode::NotFound, "not_found"),
        (ErrorCode::Internal, "internal"),
    ];
    for (code, text) in codes {
        assert_eq!(serde_json::to_value(&code).unwrap(), text);
        let decoded: ErrorCode = serde_json::from_value(text.into()).unwrap();
        assert_eq!(decoded, code);
    }
}

#[test]
fn relative_micros_are_exact_in_javascript() {
    let parse = |text: &str| serde_json::from_str::<RelativeMicros>(text).ok();

    assert_eq!(parse("0"), Some(RelativeMicros::MIN));
    assert_eq!(
        parse(&MAX_JSON_INTEGER.to_string()),
        Some(RelativeMicros::MAX)
    );
    for refused in [&(MAX_JSON_INTEGER + 1).to_string(), "-1", "1.5"] {
        assert_eq!(parse(refused), None, "{refused}");
    }
}
