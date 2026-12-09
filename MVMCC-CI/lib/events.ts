/**
 * Parses an events JSONL file that mvmcc-headless may still be writing.
 * Only complete lines are parsed: a half-written last line is skipped and
 * picked up on the next poll, instead of throwing a JSON syntax error.
 */
export function completeLines<T>(text: string): T[] {
  const lines = text.split(/\r?\n/);
  if (!text.endsWith("\n")) {
    lines.pop();
  }
  return lines.filter((line) => line.length > 0).map((line) => JSON.parse(line) as T);
}
