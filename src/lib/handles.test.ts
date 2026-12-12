import { describe, expect, it } from "vitest";
import { withSecretChips } from "./handles";

describe("withSecretChips", () => {
  it("turns handles into secret markers, reusing repeated ones", () => {
    const { source, handles } = withSecretChips(
      "Password: [n12.0], key `[p3.1]`, again [n12.0], whole [n7]. Not [x1] or [n].",
    );
    expect(source).toBe("Password: `!0!`, key `!1!`, again `!0!`, whole `!2!`. Not [x1] or [n].");
    expect(handles).toEqual(["n12.0", "p3.1", "n7"]);
  });

  it("knows stored secrets' handles", () => {
    expect(withSecretChips("Key: [s41] and [s41], not [s4.1]")).toEqual({
      source: "Key: `!0!` and `!0!`, not [s4.1]",
      handles: ["s41"],
    });
  });

  it("leaves text without handles alone", () => {
    expect(withSecretChips("plain `code`")).toEqual({ source: "plain `code`", handles: [] });
  });
});
