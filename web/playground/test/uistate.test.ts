import assert from "node:assert/strict";
import { test } from "node:test";
import { parseUiState, serializeUiState, UI_STATE_DEFAULT } from "../src/uistate.ts";

test("parseUiState: missing, empty, broken or non-object values give the default", () => {
  for (const raw of [null, undefined, "", "{", "null", "[]", "[true]", "42", '"x"', "true", "x".repeat(2000)]) {
    assert.deepEqual(parseUiState(raw), UI_STATE_DEFAULT, String(raw).slice(0, 20));
  }
});

test("parseUiState: keeps boolean fields, drops wrong types and unknown fields per field", () => {
  assert.deepEqual(parseUiState('{"editorCollapsed":true,"bottomCollapsed":false}'), { editorCollapsed: true, bottomCollapsed: false });
  assert.deepEqual(parseUiState('{"editorCollapsed":"yes","bottomCollapsed":true,"x":1}'), { editorCollapsed: false, bottomCollapsed: true });
  assert.deepEqual(parseUiState('{"editorCollapsed":1}'), { editorCollapsed: false, bottomCollapsed: false });
});

test("serializeUiState round-trips through parseUiState", () => {
  for (const s of [
    { editorCollapsed: true, bottomCollapsed: true },
    { editorCollapsed: false, bottomCollapsed: true },
    { editorCollapsed: true, bottomCollapsed: false },
  ]) {
    assert.deepEqual(parseUiState(serializeUiState(s)), s);
  }
  assert.equal(serializeUiState({ editorCollapsed: true, bottomCollapsed: false }), '{"editorCollapsed":true,"bottomCollapsed":false}');
});
