import { describe, expect, it } from "vitest";

import { formatBytes, formatRate } from "./format";

describe("formatBytes", () => {
  it("writes whole bytes as they are", () => {
    expect(formatBytes(0)).toBe("0 B");
    expect(formatBytes(1)).toBe("1 B");
    expect(formatBytes(1023)).toBe("1023 B");
  });

  it("writes larger numbers in binary units, with one digit behind the point below a hundred", () => {
    expect(formatBytes(1024)).toBe("1.0 KiB");
    expect(formatBytes(1536)).toBe("1.5 KiB");
    expect(formatBytes(12_373_278)).toBe("11.8 MiB");
    expect(formatBytes(100 * 1024)).toBe("100 KiB");
    expect(formatBytes(104_857_600)).toBe("100 MiB");
    expect(formatBytes(5 * 1024 ** 3)).toBe("5.0 GiB");
    expect(formatBytes(3 * 1024 ** 4)).toBe("3.0 TiB");
  });

  it("never writes a thousand and twenty-four of a unit", () => {
    expect(formatBytes(1024 * 1024 - 1)).toBe("1.0 MiB");
    expect(formatBytes(99.96 * 1024)).toBe("100 KiB");
    expect(formatBytes(1023.4 * 1024)).toBe("1023 KiB");
  });

  it("writes the largest unit for everything beyond it, and nothing below zero", () => {
    expect(formatBytes(2048 * 1024 ** 4)).toBe("2048 TiB");
    expect(formatBytes(-5)).toBe("0 B");
  });
});

describe("formatRate", () => {
  it("is the bytes of a second", () => {
    expect(formatRate(262_144)).toBe("256 KiB/s");
    expect(formatRate(0)).toBe("0 B/s");
  });
});
