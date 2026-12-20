// This file has no runtime use. `pnpm check` fails when a generated type does not accept the
// JSON in contracts/client. The Rust tests prove that the JSON is what the engine sends.

import authenticateRequest from "../../../../../../contracts/client/requests/authenticate.json";
import authenticateGrantRequest from "../../../../../../contracts/client/requests/authenticate_grant.json";
import cancelRequest from "../../../../../../contracts/client/requests/cancel.json";
import helloRequest from "../../../../../../contracts/client/requests/hello.json";
import subscribeRequest from "../../../../../../contracts/client/requests/subscribe.json";
import subscribeTargetRequest from "../../../../../../contracts/client/requests/subscribe_target.json";
import unsubscribeRequest from "../../../../../../contracts/client/requests/unsubscribe.json";
import authenticateResponse from "../../../../../../contracts/client/responses/authenticate.json";
import cancelResponse from "../../../../../../contracts/client/responses/cancel.json";
import errorResponse from "../../../../../../contracts/client/responses/error.json";
import retryResponse from "../../../../../../contracts/client/responses/error_retry.json";
import unknownCodeResponse from "../../../../../../contracts/client/responses/error_unknown_code.json";
import helloResponse from "../../../../../../contracts/client/responses/hello.json";
import subscribeResponse from "../../../../../../contracts/client/responses/subscribe.json";
import unsubscribeResponse from "../../../../../../contracts/client/responses/unsubscribe.json";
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
  AsImported<RequestEnvelope & { operation: { type: "authenticate" } }>,
  AsImported<RequestEnvelope & { operation: { type: "authenticate" } }>,
  AsImported<RequestEnvelope & { operation: { type: "subscribe" } }>,
  AsImported<RequestEnvelope & { operation: { type: "subscribe" } }>,
  AsImported<RequestEnvelope & { operation: { type: "unsubscribe" } }>,
  AsImported<RequestEnvelope & { operation: { type: "cancel" } }>,
] = [
  helloRequest,
  authenticateRequest,
  authenticateGrantRequest,
  subscribeRequest,
  subscribeTargetRequest,
  unsubscribeRequest,
  cancelRequest,
];

export const results: [
  AsImported<ResponseEnvelope & { result: { type: "hello" } }>,
  AsImported<ResponseEnvelope & { result: { type: "authenticate" } }>,
  AsImported<ResponseEnvelope & { result: { type: "subscribe" } }>,
  AsImported<ResponseEnvelope & { result: { type: "unsubscribe" } }>,
  AsImported<ResponseEnvelope & { result: { type: "cancel" } }>,
] = [helloResponse, authenticateResponse, subscribeResponse, unsubscribeResponse, cancelResponse];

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
