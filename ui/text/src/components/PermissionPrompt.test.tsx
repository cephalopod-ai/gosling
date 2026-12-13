import assert from "node:assert/strict";
import test from "node:test";
import { permissionPromptLayout, textModePermission } from "./PermissionPrompt.js";

test("permission options and input fit short terminals and retain the selected choice", () => {
  for (const height of [4, 5, 7, 10, 12, 24, 40]) {
    for (const count of [1, 4, 7, 20, 64]) {
      for (const hasInput of [false, true]) {
        for (let selected = 0; selected < count; selected++) {
          const layout = permissionPromptLayout(
            height,
            count,
            hasInput,
            selected,
          );
          const rows =
            4 +
            layout.optionRows +
            Number(layout.showOptionIndicator) +
            (layout.payloadLineBudget > 0 ? 1 + layout.payloadLineBudget : 0) +
            (layout.showFooter ? 2 : 0);
          assert.ok(rows <= height, `${height} rows with ${count} choices`);
          if (layout.optionRows > 0) {
            assert.ok(selected >= layout.optionStart);
            assert.ok(selected < layout.optionStart + layout.optionRows);
          }
        }
      }
    }
  }
});

test("text mode cannot grant a protected request even with --yes", () => {
  const options = [
    { optionId: "once", kind: "allow_once" as const, name: "Allow once" },
    { optionId: "deny", kind: "reject_once" as const, name: "Decline" },
  ];
  const request = {
    sessionId: "test",
    options,
    toolCall: { toolCallId: "first", title: "Tool" },
  };
  const protectedRequest = {
    ...request,
    toolCall: {
      ...request.toolCall,
      _meta: { gosling: { permission: { requiresUserInteraction: true } } },
    },
  };
  const declined = { outcome: { outcome: "selected", optionId: "deny" } };
  assert.deepEqual(textModePermission(request, false), declined);
  assert.deepEqual(textModePermission(request, true), {
    outcome: { outcome: "selected", optionId: "once" },
  });
  for (const yes of [false, true]) {
    assert.deepEqual(textModePermission(protectedRequest, yes), declined);
    assert.deepEqual(
      textModePermission({ ...protectedRequest, options: options.slice(0, 1) }, yes),
      { outcome: { outcome: "cancelled" } },
    );
  }
  assert.deepEqual(
    textModePermission({ ...request, options: options.slice(0, 1) }, false),
    { outcome: { outcome: "cancelled" } },
  );
});
