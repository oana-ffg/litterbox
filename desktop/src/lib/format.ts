const DAY = 86_400;
let base = 1000;

/** Windows counts in 1024s and macOS in 1000s, so the numbers match each system's own. */
export function useWindowsUnits(windows: boolean) {
  base = windows ? 1024 : 1000;
}

export function size(bytes: number): string {
  let value = bytes;
  let unit = "bytes";
  for (const next of ["KB", "MB", "GB", "TB"]) {
    if (value < base) break;
    value /= base;
    unit = next;
  }
  const digits = unit === "bytes" || unit === "KB" || value >= 100 ? 0 : 1;
  return `${value.toFixed(digits)} ${unit}`;
}

export function signed(bytes: number): string {
  return `${bytes < 0 ? "−" : "+"}${size(Math.abs(bytes))}`;
}

export function age(time: number, now = Date.now() / 1000): string {
  const seconds = now - time;
  if (seconds < 120) return "just now";
  if (seconds < 7200) return `${Math.floor(seconds / 60)} minutes ago`;
  if (seconds < 2 * DAY) return `${Math.floor(seconds / 3600)} hours ago`;
  if (seconds < 60 * DAY) return `${Math.floor(seconds / DAY)} days ago`;
  return new Date(time * 1000).toLocaleDateString(undefined, { month: "short", year: "numeric" });
}

export const count = (number: number, one: string, many = `${one}s`) =>
  `${number.toLocaleString()} ${number === 1 ? one : many}`;
