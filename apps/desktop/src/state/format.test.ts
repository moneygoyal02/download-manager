import { describe, expect, it } from "vitest";

import {
  formatBytes,
  formatCount,
  formatDuration,
  formatMoment,
  formatPercent,
  formatRate,
} from "./format";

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

describe("formatCount", () => {
  it("puts a comma between the thousands", () => {
    expect(formatCount(0)).toBe("0");
    expect(formatCount(999)).toBe("999");
    expect(formatCount(1000)).toBe("1,000");
    expect(formatCount(100_000)).toBe("100,000");
    expect(formatCount(12_345_678)).toBe("12,345,678");
  });
});

describe("formatPercent", () => {
  it("writes whole per cent, and cuts what is given beyond them", () => {
    expect(formatPercent(0)).toBe("0 %");
    expect(formatPercent(62)).toBe("62 %");
    expect(formatPercent(99.9)).toBe("99 %");
    expect(formatPercent(100)).toBe("100 %");
  });

  it("stays between nothing and all", () => {
    expect(formatPercent(-3)).toBe("0 %");
    expect(formatPercent(170)).toBe("100 %");
  });
});

describe("formatDuration", () => {
  it("writes minutes and seconds below an hour", () => {
    expect(formatDuration(9)).toBe("0:09");
    expect(formatDuration(75)).toBe("1:15");
    expect(formatDuration(3599)).toBe("59:59");
  });

  it("writes hours with them below a day, and days and hours from there on", () => {
    expect(formatDuration(3600)).toBe("1:00:00");
    expect(formatDuration(86_399)).toBe("23:59:59");
    expect(formatDuration(86_400)).toBe("1 d 0 h");
    expect(formatDuration(3 * 86_400 + 5 * 3600 + 59)).toBe("3 d 5 h");
  });

  it("counts a part of a second as a whole one, and nothing below none", () => {
    expect(formatDuration(0.2)).toBe("0:01");
    expect(formatDuration(0)).toBe("0:00");
    expect(formatDuration(-4)).toBe("0:00");
  });
});

describe("formatMoment", () => {
  it("writes the day and the minute by the clock of this computer, the year first", () => {
    // Made from the parts of a moment of this computer, so that the test holds in every zone.
    expect(formatMoment(new Date(2026, 11, 12, 15, 4, 59).getTime())).toBe("2026-12-12 15:04");
    expect(formatMoment(new Date(2027, 0, 3, 0, 0, 0).getTime())).toBe("2027-01-03 00:00");
  });
});
