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

import type { RequestEnvelope, ResponseEnvelope, UpdateEnvelope } from "./client-bindings";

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

export const requests: AsImported<RequestEnvelope>[] = [helloRequest, cancelRequest];

export const responses: AsImported<ResponseEnvelope>[] = [
  helloResponse,
  cancelResponse,
  errorResponse,
  retryResponse,
  unknownCodeResponse,
];

export const updates: AsImported<UpdateEnvelope<Rows, Rows>>[] = [
  snapshotUpdate,
  deltaUpdate,
  gapUpdate,
];
