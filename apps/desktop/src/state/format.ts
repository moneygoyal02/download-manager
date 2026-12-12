// Numbers as the interface writes them. The units are binary: a mebibyte is 1,048,576 bytes,
// which is what the engine and the system count in.

const UNITS = ["B", "KiB", "MiB", "GiB", "TiB"] as const;

/**
 * A number of bytes with its unit: whole bytes as they are, everything larger with one digit
 * behind the point below a hundred of its unit and with none from there on.
 */
export function formatBytes(bytes: number): string {
  let value = Math.max(0, bytes);
  let unit = 0;
  while (value >= 1024 && unit < UNITS.length - 1) {
    value /= 1024;
    unit += 1;
  }
  // 1,023.96 KiB would be written as "1024 KiB": it is the next unit by then.
  if (unit > 0 && unit < UNITS.length - 1 && value >= 1023.5) {
    value /= 1024;
    unit += 1;
  }
  const digits = unit === 0 || value >= 99.95 ? 0 : 1;
  return `${value.toFixed(digits)} ${UNITS[unit] ?? "B"}`;
}

/** A rate, in bytes a second, as the engine counts it. */
export function formatRate(bytesPerSecond: number): string {
  return `${formatBytes(bytesPerSecond)}/s`;
}
