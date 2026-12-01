import { Channel, invoke } from "@tauri-apps/api/core";

import type { Transport } from "./transport";

/** The transport used inside the desktop shell: one command for requests, one channel for events. */
export function createTauriTransport(): Transport {
  return {
    request(envelope) {
      return invoke<unknown>("engine_request", { request: envelope });
    },

    async subscribe(onEvent) {
      let delivering = true;
      const channel = new Channel<unknown>();
      channel.onmessage = (message) => {
        if (delivering) {
          onEvent(message);
        }
      };
      await invoke("engine_subscribe", { channel });
      return () => {
        delivering = false;
      };
    },
  };
}
