/** Small read-only preview lexer. Offsets refer to the original UTF-16 line,
 * so the reader can place a search hit or a column across token boundaries. */
export interface FileToken {
  from: number;
  to: number;
  kind: "comment" | "keyword" | "string" | "number";
}

const keywords = {
  script: new Set(("abstract as async await boolean break case catch class const constructor continue declare default delete do else enum "
    + "export extends false finally for from function if implements import in instanceof interface keyof let new null number of "
    + "private protected public readonly return satisfies static string super switch this throw true try type typeof undefined var void while yield").split(" ")),
  rust: new Set(("as async await break const continue crate dyn else enum extern false fn for if impl in let loop match mod move mut pub "
    + "ref return self Self static struct super trait true type unsafe use where while").split(" ")),
  json: new Set(["true", "false", "null"]),
  python: new Set(("False None True and as assert async await break class continue def del elif else except finally for from global "
    + "if import in is lambda nonlocal not or pass raise return try while with yield").split(" ")),
};

function language(name: string) {
  if (/\.(?:[cm]?[jt]s|[jt]sx)$/i.test(name)) return "script";
  if (/\.rs$/i.test(name)) return "rust";
  if (/\.json[cl]?$/i.test(name)) return "json";
  if (/\.pyi?$/i.test(name)) return "python";
  return null;
}

// Only visit the virtualized window. Reset at unsupported or oversized input
// instead of scanning the rest of a large file for parser state.
export function fileSyntax(name: string, lines: string[], start: number, end: number): FileToken[][] {
  const lang = language(name);
  if (!lang) return [];
  const result: FileToken[][] = [];
  const token = /\/\/|\/\*|["'`#]|[$_\p{ID_Start}][$_\p{ID_Continue}]*|0[xX][\da-fA-F_]+|0[bB][01_]+|0[oO][0-7_]+|\d[\d_]*(?:\.\d[\d_]*)?(?:[eE][+-]?\d+)?/gu;
  let block = false;
  for (let i = start; i < end; i++) {
    const line = lines[i];
    const spans: FileToken[] = [];
    result.push(spans);
    if (line.length > 2048) {
      block = false;
      continue;
    }
    token.lastIndex = 0;
    while (token.lastIndex < line.length) {
      if (spans.length >= 128) {
        spans.length = 0;
        block = false;
        break;
      }
      const match = block ? null : token.exec(line);
      if (!block && !match) break;
      const word = match?.[0] ?? "";
      const from = match?.index ?? 0;
      let kind: FileToken["kind"];
      if (block || (word === "/*" && lang !== "python")) {
        const close = line.indexOf("*/", token.lastIndex);
        block = close === -1;
        token.lastIndex = block ? line.length : close + 2;
        kind = "comment";
      } else if (word === (lang === "python" ? "#" : "//")) {
        token.lastIndex = line.length;
        kind = "comment";
      } else if (word === '"' || word === "'" || (word === "`" && lang === "script")) {
        // Don't consume a Rust lifetime as a character literal.
        if (lang === "rust" && word === "'" && /[a-zA-Z_]/.test(line[from + 1] ?? "") && line[from + 2] !== "'") continue;
        let to = token.lastIndex;
        while (to < line.length) {
          const char = line[to++];
          if (char === word) break;
          if (char === "\\" && to < line.length) to++;
        }
        token.lastIndex = to;
        kind = lang === "json" && /^\s*:/.test(line.slice(to)) ? "keyword" : "string";
      } else if (/^\d/.test(word)) kind = "number";
      else if (keywords[lang].has(word)) kind = "keyword";
      else continue;
      spans.push({ from, to: token.lastIndex, kind });
    }
  }
  return result;
}
