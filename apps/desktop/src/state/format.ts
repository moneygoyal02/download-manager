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

// The interface is in English for now, and writes its numbers as English does on every
// machine: a count does not change its looks with the settings of a system.
const COUNT = new Intl.NumberFormat("en-US", { maximumFractionDigits: 0 });

/** A count, with a comma between its thousands. */
export function formatCount(count: number): string {
  return COUNT.format(count);
}

/** A number of whole per cent, from 0 to 100, as it is written. */
export function formatPercent(percent: number): string {
  return `${String(Math.min(100, Math.max(0, Math.floor(percent))))} %`;
}

function twoDigits(value: number): string {
  return String(value).padStart(2, "0");
}

/**
 * How long something takes, from a number of seconds: minutes and seconds below an hour, hours
 * with them below a day, and days and hours from there on. A part of a second counts as a
 * whole one, so that nothing which is not over has no time left.
 */
export function formatDuration(seconds: number): string {
  const whole = Math.max(0, Math.ceil(seconds));
  const days = Math.floor(whole / 86_400);
  const hours = Math.floor((whole % 86_400) / 3600);
  const minutes = Math.floor((whole % 3600) / 60);
  if (days > 0) {
    return `${String(days)} d ${String(hours)} h`;
  }
  if (hours > 0) {
    return `${String(hours)}:${twoDigits(minutes)}:${twoDigits(whole % 60)}`;
  }
  return `${String(minutes)}:${twoDigits(whole % 60)}`;
}

/**
 * A moment, given in milliseconds since 1970, as the list writes it: the day and the minute by
 * the clock of this computer, the year first, so that moments read in their order.
 */
export function formatMoment(milliseconds: number): string {
  const moment = new Date(milliseconds);
  const day = `${String(moment.getFullYear())}-${twoDigits(moment.getMonth() + 1)}-${twoDigits(moment.getDate())}`;
  return `${day} ${twoDigits(moment.getHours())}:${twoDigits(moment.getMinutes())}`;
}
