// The engine protocol as seen from TypeScript.
//
// Everything about individual messages is generated from the Rust crate `ipc-protocol`
// (`cargo xtask gen-types`). Only the generic envelope shapes below are written by hand, and the
// samples of `wire-samples.ts`, which hold the generated types to what the wire carries.

import type { EventMap, MethodMap } from "./methods";
import type { ErrorBody } from "./types";

export type * from "./types";
export { EVENT_TOPICS, LIMITS, PROTOCOL_VERSION } from "./methods";
export type { EventMap, MethodMap } from "./methods";

export type MethodName = keyof MethodMap;
export type EventName = keyof EventMap;

/** A request as it travels to the engine. `params` is omitted for methods that take none. */
export interface RequestEnvelope<M extends MethodName = MethodName> {
  v: number;
  id: number;
  method: M;
  params?: MethodMap[M]["params"];
}

/** The answer to one request: a result, or an error with a stable code. */
export type ResponseEnvelope<M extends MethodName = MethodName> =
  | { v: number; id: number; ok: true; result: MethodMap[M]["result"] }
  | { v: number; id: number; ok: false; error: ErrorBody };

/** A message the engine sends without being asked. */
export type EventEnvelope = {
  [E in EventName]: { v: number; event: E; data: EventMap[E] };
}[EventName];
