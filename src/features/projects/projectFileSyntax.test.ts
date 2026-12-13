import { expect, it } from "vitest";
import { fileSyntax } from "./projectFileSyntax";

function tokens(name: string, text: string) {
  return fileSyntax(name, [text], 0, 1)[0]?.map(token => [token.kind, text.slice(token.from, token.to)]);
}

it("distinguishes string delimiters, comments and numbers in supported source files", () => {
  expect(tokens("app.mjs", 'const url = "https://test/123"; // 42')).toEqual([
    ["keyword", "const"], ["string", '"https://test/123"'], ["comment", "// 42"],
  ]);
  expect(tokens("lib.rs", "pub fn view<'a>(s: &'a str) { let n = 1_024; }")).toEqual([
    ["keyword", "pub"], ["keyword", "fn"], ["keyword", "let"], ["number", "1_024"],
  ]);
  expect(tokens("settings.JSONC", '{"tip": "a\\"//b", "scale": 1.2e-5, "ok": true}')).toEqual([
    ["keyword", '"tip"'], ["string", '"a\\"//b"'], ["keyword", '"scale"'], ["number", "1.2e-5"],
    ["keyword", '"ok"'], ["keyword", "true"],
  ]);
  expect(tokens("task.py", 'return "# done" # 12')).toEqual([
    ["keyword", "return"], ["string", '"# done"'], ["comment", "# 12"],
  ]);
});

it("only scans the requested window and preserves raw unknown, long or dense lines", () => {
  const lines = ["ignored", "/* begin", "  const x = 4;", "*/ let v = 0xff;", "ignored"];
  const spans = fileSyntax("a.ts", lines, 1, 4);
  expect(spans.map(row => row.map(token => token.kind))).toEqual([
    ["comment"], ["comment"], ["comment", "keyword", "number"],
  ]);
  expect(tokens("README.md", "const a = 123")).toBeUndefined();
  expect(tokens("a.js", 'let s = "' + "x".repeat(4096) + '"')).toEqual([]);
  expect(tokens("data.json", "[1,".repeat(150))).toEqual([]);
});
