// This file has no runtime use. `pnpm typecheck` fails when a generated type does not accept the
// JSON in contracts/client. The Rust tests prove that the JSON is what the engine sends.

import cancelRequest from "../../../../../../contracts/client/requests/cancel.json";
import helloRequest from "../../../../../../contracts/client/requests/hello.json";
import cancelResponse from "../../../../../../contracts/client/responses/cancel.json";
import errorResponse from "../../../../../../contracts/client/responses/error.json";
import retryResponse from "../../../../../../contracts/client/responses/error_retry.json";
import unknownCodeResponse from "../../../../../../contracts/client/responses/error_unknown_code.json";
import helloResponse from "../../../../../../contracts/client/responses/hello.json";
import deltaUpdate from "../../../../../../contracts/client/updates/delta.json";
import gapUpdate from "../../../../../../contracts/client/updates/gap.json";
import snapshotUpdate from "../../../../../../contracts/client/updates/snapshot.json";

import type {
  RequestEnvelope,
  RequestError,
  ResponseEnvelope,
  UpdateEnvelope,
} from "./client-bindings";

/**
 * The type `T` with `string` in place of each literal and each ID. TypeScript gives every text in an
 * imported JSON file the type `string`.
 */
type AsImported<T> = T extends string
  ? string
  : T extends number
    ? number
    : { [Key in keyof T]: AsImported<T[Key]> };

/** The payload of the update fixtures. */
type Rows = { rows: string[] };

/** A response with an error. */
type ErrorResponse = AsImported<ResponseEnvelope & { error: RequestError }>;

/** An update with the payload of the update fixtures. */
type RowsUpdate = UpdateEnvelope<Rows, Rows>;

// Each type below names one variant. Without the name, a variant that has only a `type` field, such
// as `gap`, accepts every message, because `AsImported` makes its `type` a `string`.
// Each constant is a tuple. In an array, TypeScript gives similar messages one common type and does
// not check an optional field that only some of them have.

export const requests: [
  AsImported<RequestEnvelope & { operation: { type: "hello" } }>,
  AsImported<RequestEnvelope & { operation: { type: "cancel" } }>,
] = [helloRequest, cancelRequest];

export const results: [
  AsImported<ResponseEnvelope & { result: { type: "hello" } }>,
  AsImported<ResponseEnvelope & { result: { type: "cancel" } }>,
] = [helloResponse, cancelResponse];

export const errors: [ErrorResponse, ErrorResponse, ErrorResponse] = [
  errorResponse,
  retryResponse,
  unknownCodeResponse,
];

export const updates: [
  AsImported<RowsUpdate & { update: { type: "snapshot" } }>,
  AsImported<RowsUpdate & { update: { type: "delta" } }>,
  AsImported<RowsUpdate & { update: { type: "gap" } }>,
] = [snapshotUpdate, deltaUpdate, gapUpdate];
