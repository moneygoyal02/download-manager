/**
 * How envelopes reach the engine. The real implementation goes through the desktop shell; tests
 * supply an in-memory one. Nothing in the interface reaches the engine any other way.
 */
export interface Transport {
  /** Sends one request envelope and resolves with the response envelope. */
  request(envelope: unknown): Promise<unknown>;

  /** Starts delivering event envelopes. Resolves with a function that stops delivery. */
  subscribe(onEvent: (event: unknown) => void): Promise<() => void>;
}
