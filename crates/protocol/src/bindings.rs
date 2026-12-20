//! The TypeScript types of the client schema, and the check that the committed file is current.
//!
//! The module exists in tests only, so the release candidates of Specta never reach a product.

use std::fs;
use std::path::PathBuf;

use specta::Types;
use specta::datatype::{DataType, NamedDataType, Reference};
use specta_typescript::{Branded, Exporter, Typescript};

use crate::client::{RequestEnvelope, ResponseEnvelope, UpdateEnvelope};
use crate::ids;
use crate::units::{MonotonicNanos, RelativeMicros, UtcNanos};

/// The command that writes the file again. `docs/development.md` repeats it.
const REGENERATE: &str =
    "cargo test --locked -p overclock-protocol --lib -- --ignored regenerate_bindings";

/// Returns the types that the desktop can use. Specta adds each type that these refer to.
fn client_types() -> Types {
    Types::default()
        .register::<RequestEnvelope>()
        .register::<ResponseEnvelope>()
        // Specta exports the generic type. The arguments have no effect.
        .register::<UpdateEnvelope<(), ()>>()
        .register::<RelativeMicros>()
}

/// Converts `types` to the text of a TypeScript file.
fn render(types: Types) -> String {
    let header =
        format!("// Generated from crates/protocol. Do not edit. To regenerate:\n// {REGENERATE}");
    Exporter::from(Typescript::default())
        .framework_prelude(header)
        .export(&types.map(brand_text), specta_serde::Format)
        .expect("every client type must have a TypeScript form")
}

/// Makes each ID and open name a distinct TypeScript type. Other types stay as they are.
fn brand_text(mut named: NamedDataType) -> NamedDataType {
    if named.module_path.ends_with("::ids") {
        let branded =
            |inner| DataType::Reference(Reference::opaque(Branded::new(named.name.clone(), inner)));
        named.ty = named.ty.take().map(branded);
    }
    named
}

/// Returns the path of the committed file.
fn bindings_path() -> PathBuf {
    let crate_dir = env!("CARGO_MANIFEST_DIR");
    PathBuf::from(crate_dir)
        .join("../../apps/desktop/src/features/shared/protocol/client-bindings.ts")
}

#[test]
#[ignore = "this is the command that writes the file, not a check"]
fn regenerate_bindings() {
    let path = bindings_path();
    let directory = path.parent().expect("the path has a directory");
    fs::create_dir_all(directory).expect("the directory must be writable");
    fs::write(&path, render(client_types())).expect("the file must be writable");
}

#[test]
fn committed_bindings_are_current() {
    let committed = fs::read_to_string(bindings_path()).unwrap_or_default();

    // `assert!` and not `assert_eq!`, which prints both files before the command.
    assert!(
        committed == render(client_types()),
        "the TypeScript bindings do not match the client schema. To update them, run:\n\n    \
         {REGENERATE}\n"
    );
}

#[test]
fn bindings_have_no_worker_type() {
    let types = client_types();

    let worker_types: Vec<_> = types
        .iter_sorted()
        .filter(|named| named.module_path.ends_with("::worker"))
        .map(|named| &named.name)
        .collect();
    assert!(worker_types.is_empty(), "worker types: {worker_types:?}");
}

#[test]
fn bindings_describe_the_json_of_each_kind_of_type() {
    // No client message has an absolute time yet.
    let types = client_types()
        .register::<UtcNanos>()
        .register::<MonotonicNanos>()
        .register::<ids::TargetId>();
    let text = render(types);

    for expected in [
        "export type UtcNanos = string;",
        "export type MonotonicNanos = string;",
        "export type RelativeMicros = number;",
        "export type Sequence = number;",
        r#"export type RequestId = string & { readonly __brand: "RequestId" };"#,
        r#"export type TargetId = string & { readonly __brand: "TargetId" };"#,
        r#"type: "cancel""#,
        r#""deadline_exceeded""#,
        "retry_after_ms?: RetryAfterMillis,",
        "grant_id?: GrantId,",
        "target_id?: TargetId,",
        "{ result: OperationResult }) & { error?: never }",
        "{ error: RequestError }) & { result?: never }",
    ] {
        assert!(text.contains(expected), "{expected:?} is not in:\n{text}");
    }
}
