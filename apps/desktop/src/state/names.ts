import type { DownloadSummary } from "@dlm/protocol";

/**
 * Characters that are not drawn, or that turn round the direction in which what follows them is
 * drawn. An address could carry them to show another ending than it has.
 */
const NOT_DRAWN = /[\p{Cc}\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/gu;

/**
 * The end of an address, as it reads: the last part of its path, or the host where the path has
 * none. An address that cannot be read is shown as it is written.
 */
export function endOfAddress(address: string): string {
  let url: URL;
  try {
    url = new URL(address);
  } catch {
    return address;
  }
  const last = url.pathname
    .split("/")
    .filter((part) => part !== "")
    .at(-1);
  if (last === undefined) {
    return url.host === "" ? address : url.host;
  }
  let read = last;
  try {
    read = decodeURIComponent(last);
  } catch {
    // A part that is not text written with per cent signs is shown as it is written.
  }
  const drawn = read.replace(NOT_DRAWN, "");
  return drawn === "" ? last : drawn;
}

/**
 * What a download is called, in the list and wherever the page speaks of it: the name of its file, which the engine has once the
 * user or a server named it. Until then the download is told from the others by the end of its
 * address, which is what the engine itself names a file by when nobody names it.
 */
export function nameOf(row: DownloadSummary): string {
  return row.file_name === undefined || row.file_name === ""
    ? endOfAddress(row.url)
    : row.file_name;
}
