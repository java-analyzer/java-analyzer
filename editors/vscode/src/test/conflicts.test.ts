import * as assert from "node:assert/strict";
import { describe, it } from "node:test";

import {
  findConflictingExtensions,
  formatConflictMessage,
} from "../conflicts.js";

describe("conflicting Java extension detection", () => {
  it("returns empty array when no conflicting extensions are installed", () => {
    assert.deepEqual(
      findConflictingExtensions(["java-analyzer.java-analyzer", "vscjava.vscode-java-debug"]),
      [],
    );
  });

  it("detects known competing Java LSP extensions case-insensitively in canonical order", () => {
    const found = findConflictingExtensions([
      "oracle.oracle-java",
      "RedHat.Java",
      "unrelated.ext",
    ]);
    assert.deepEqual(
      found.map((c) => c.id),
      ["redhat.java", "oracle.oracle-java"],
    );
  });

  it("formats a clear warning message listing detected extensions", () => {
    const found = findConflictingExtensions(["redhat.java"]);
    const msg = formatConflictMessage(found);
    assert.match(msg, /redhat\.java/);
    assert.match(msg, /duplicate diagnostics/i);
  });
});
