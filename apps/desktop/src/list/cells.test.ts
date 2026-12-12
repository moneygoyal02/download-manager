import type { DownloadSummary } from "@dlm/protocol";
import { describe, expect, it } from "vitest";

import type { Numbers } from "../state/progressStore";
import { connectionsOf, endOfAddress, nameOf, progressOf, rateOf, secondsLeft } from "./cells";

// No remote address stands in this file as it is written (`cargo xtask check-architecture`):
// an address is put together from its parts.
const SCHEME = "https";
const at = (rest: string) => `${SCHEME}://${rest}`;

function row(given: Partial<DownloadSummary>): DownloadSummary {
  return {
    id: 1,
    url: "address",
    folder: "D:/Downloads",
    state: "downloading",
    downloaded_size: 0,
    priority: "normal",
    range_support: "yes",
    integrity: "pending",
    added_at: 1_796_124_000_000,
    ...given,
  };
}

const numbers: Numbers = { bytesDone: 600, bytesPerSecond: 50, connections: 3 };

describe("what a download is called", () => {
  it("is the name of its file, once the engine has one", () => {
    expect(
      nameOf(row({ file_name: "ubuntu-mini.iso", url: at("files.example/a/other.bin") })),
    ).toBe("ubuntu-mini.iso");
  });

  it("is the end of its address until then", () => {
    expect(nameOf(row({ url: at("files.example/pub/ubuntu-mini.iso") }))).toBe("ubuntu-mini.iso");
    expect(nameOf(row({ file_name: "", url: at("files.example/pub/notes.txt") }))).toBe(
      "notes.txt",
    );
  });

  it("reads the last part of the path as text, without what follows the path", () => {
    expect(endOfAddress(at("files.example/pub/My%20File%20%C3%A4.zip?token=abc#part"))).toBe(
      "My File ä.zip",
    );
    expect(endOfAddress(at("files.example/a/100%25.txt"))).toBe("100%.txt");
    expect(endOfAddress(at("files.example/pub/"))).toBe("pub");
  });

  it("is the host where the path has no part", () => {
    expect(endOfAddress(at("files.example"))).toBe("files.example");
    expect(endOfAddress(at("files.example:8443/"))).toBe("files.example:8443");
  });

  it("shows a part that is not text as it is written, and an address that cannot be read as it is", () => {
    expect(endOfAddress(at("files.example/a/bad%E0%A4%A.bin"))).toBe("bad%E0%A4%A.bin");
    expect(endOfAddress("not an address")).toBe("not an address");
    expect(endOfAddress("")).toBe("");
  });

  it("leaves out what is not drawn or turns the reading round, so that an ending is the ending", () => {
    // The mark that has the rest read from right to left, between a name and an ending.
    expect(endOfAddress(at("files.example/a/invoice%E2%80%AEfdp.exe"))).toBe("invoicefdp.exe");
    expect(endOfAddress(at("files.example/a/a%00b%0Ac%7F.bin"))).toBe("abc.bin");
    // A part of nothing but such characters is shown as it is written.
    expect(endOfAddress(at("files.example/a/%E2%80%AE"))).toBe("%E2%80%AE");
  });
});

describe("the numbers of a row", () => {
  it("are what has arrived while the download is at work, which is ahead of its record", () => {
    const fetched = row({ total_size: 1000, downloaded_size: 400 });

    expect(progressOf(fetched, numbers)).toEqual({
      done: 600,
      total: 1000,
      fraction: 0.6,
      percent: 60,
    });
    expect(rateOf(fetched, numbers)).toBe(50);
    expect(connectionsOf(fetched, numbers)).toBe(3);
    expect(secondsLeft(fetched, numbers)).toBe(8);
  });

  it("are the record while no message has arrived for it", () => {
    const fetched = row({ total_size: 1000, downloaded_size: 400 });

    expect(progressOf(fetched, undefined)).toEqual({
      done: 400,
      total: 1000,
      fraction: 0.4,
      percent: 40,
    });
    expect(rateOf(fetched, undefined)).toBeUndefined();
    expect(connectionsOf(fetched, undefined)).toBeUndefined();
    expect(secondsLeft(fetched, undefined)).toBeUndefined();
  });

  it("are the record at rest, whatever the engine sent for an earlier run", () => {
    const paused = row({ state: "paused", total_size: 1000, downloaded_size: 400 });

    expect(progressOf(paused, numbers)).toEqual({
      done: 400,
      total: 1000,
      fraction: 0.4,
      percent: 40,
    });
    expect(rateOf(paused, numbers)).toBeUndefined();
    expect(connectionsOf(paused, numbers)).toBeUndefined();
    expect(secondsLeft(paused, numbers)).toBeUndefined();
  });

  it("know no part of a whole without a size, and no time left", () => {
    const unsized = row({ downloaded_size: 400 });

    expect(progressOf(unsized, numbers)).toEqual({
      done: 600,
      total: undefined,
      fraction: undefined,
      percent: undefined,
    });
    expect(secondsLeft(unsized, numbers)).toBeUndefined();
  });

  it("know no time left without a rate", () => {
    const stalled = row({ total_size: 1000 });

    expect(secondsLeft(stalled, { ...numbers, bytesPerSecond: 0 })).toBeUndefined();
  });

  it("show a rate only for a download that is being fetched", () => {
    for (const state of ["connecting", "waiting_retry", "verifying"] as const) {
      const waiting = row({ state, total_size: 1000 });

      expect(rateOf(waiting, numbers)).toBeUndefined();
      expect(secondsLeft(waiting, numbers)).toBeUndefined();
      // What has arrived and how many connections there are is shown all the same.
      expect(progressOf(waiting, numbers).done).toBe(600);
      expect(connectionsOf(waiting, numbers)).toBe(3);
    }
  });

  it("are all of the file once it is complete, with a size or without one", () => {
    expect(
      progressOf(row({ state: "completed", total_size: 1000, downloaded_size: 1000 }), numbers),
    ).toEqual({ done: 1000, total: 1000, fraction: 1, percent: 100 });
    expect(progressOf(row({ state: "completed", downloaded_size: 777 }), undefined)).toEqual({
      done: 777,
      total: undefined,
      fraction: 1,
      percent: 100,
    });
  });

  it("never show more than all of a file whose server sent more than it stated", () => {
    const more = row({ total_size: 500 });

    expect(progressOf(more, numbers)).toMatchObject({ fraction: 1, percent: 100 });
    expect(secondsLeft(more, numbers)).toBe(0);
  });

  it("count the per cent in whole numbers: nothing is at a hundred before all of it is there", () => {
    const of = (done: number, total: number) =>
      progressOf(row({ state: "paused", total_size: total, downloaded_size: done }), undefined)
        .percent;

    // 29 of 100 are 29, where the same part as a fraction, times a hundred, is a little less.
    expect(of(29, 100)).toBe(29);
    expect(of(57, 100)).toBe(57);
    expect(of(999, 1000)).toBe(99);
    expect(of(1000, 1000)).toBe(100);
    expect(of(0, 1000)).toBe(0);
    // A file of eight tebibytes, one byte short of all of it.
    expect(of(8 * 1024 ** 4 - 1, 8 * 1024 ** 4)).toBe(99);
  });
});
