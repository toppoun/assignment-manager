import { createInterface } from "node:readline";

// The first frame is trusted driver source from the parent. Reuse the iterator
// for the remaining JSON frames, which may already be buffered by readline.
const input = createInterface({ input: process.stdin });
const lines = input[Symbol.asyncIterator]();
const parent = process.platform === "darwin" ? new AbortController() : undefined;
const interrupt = () => parent.abort();
if (parent) {
  input.once("close", interrupt);
  process.stdout.on("error", interrupt);
  process.on("SIGTERM", interrupt);
  process.on("SIGINT", interrupt);
}

try {
  const { value, done } = await lines.next();
  if (!done) {
    const source = Buffer.from(JSON.parse(value), "utf8").toString("base64");
    const { runDriver, fixture } = await import("data:text/javascript;base64," + source);
    if (typeof runDriver !== "function") throw new Error();
    process.stdout.write('{"stage":"ready"}\n');
    await runDriver(lines, parent?.signal, fixture);
  }
} catch {
  process.exitCode = 1;
} finally {
  if (parent) {
    process.off("SIGTERM", interrupt);
    process.off("SIGINT", interrupt);
  }
  input.close();
  process.stdin.destroy();
}
