import { describe, expect, it } from "vitest";
import { connectErrorText, databaseAccess, hasNotionToken, NO_AUTH, notionTag } from "./notionAuth";
import { t } from "./i18n";

const A = "aaaaaaaabbbbccccddddeeeeeeeeeeee";
const C = "11111111222233334444555555555555";

describe("databaseAccess", () => {
  it("finds shared databases, with or without dashes", () => {
    const visible = [{ id: A, title: "Assignments" }, { id: C, title: "Courses" }];
    expect(databaseAccess({ assignments: "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee", courses: C }, visible)).toEqual({
      assignments: "ok",
      courses: "ok",
    });
  });

  it("flags a configured database the token cannot see", () => {
    expect(databaseAccess({ assignments: A, courses: C }, [{ id: A, title: "Assignments" }])).toEqual({
      assignments: "ok",
      courses: "missing",
    });
    expect(databaseAccess({ assignments: A }, [])).toEqual({ assignments: "missing", courses: "unset" });
  });

  it("says unset when no id is configured yet", () => {
    expect(databaseAccess({ assignments: "", courses: null }, [{ id: A, title: "x" }])).toEqual({
      assignments: "unset",
      courses: "unset",
    });
  });
});

describe("token source", () => {
  it("either the login or the manual token is enough", () => {
    expect(hasNotionToken({ connected: true, manualToken: false })).toBe(true);
    expect(hasNotionToken({ connected: false, manualToken: true })).toBe(true);
    expect(hasNotionToken({ connected: false, manualToken: false })).toBe(false);
  });
});

describe("notionTag", () => {
  const base = { configured: true, problems: false, synced: true };
  it("shows log in again before anything else", () => {
    expect(notionTag({ ...NO_AUTH, needsLogin: true, manualToken: true }, base).label).toBe("g.needsLogin");
  });
  it("is connected, needs attention, or not connected", () => {
    expect(notionTag({ ...NO_AUTH, connected: true }, base)).toEqual({ tone: "done", label: "int.connected" });
    expect(notionTag({ ...NO_AUTH, connected: true }, { ...base, problems: true }).label).toBe("int.attention");
    expect(notionTag(NO_AUTH, { configured: false, problems: false, synced: false }).label).toBe("int.notConnected");
  });
});

describe("connectErrorText", () => {
  it("explains each way a login can fail", () => {
    expect(connectErrorText({ kind: "invalid" })).toBe(t("n.err.setup"));
    expect(connectErrorText({ kind: "unauthorized" })).toBe(t("n.err.refused"));
    expect(connectErrorText({ kind: "timeout" })).toBe(t("n.err.timeout"));
    expect(connectErrorText({ kind: "offline" })).toBe(t("n.err.port"));
    expect(connectErrorText({ kind: "noToken" })).toBe(t("n.err.noSetup"));
    expect(connectErrorText({ kind: "http", status: 500 })).toBe(t("api.http", { status: 500 }));
    expect(connectErrorText("garbage")).toBe(t("api.badResponse"));
  });
});
