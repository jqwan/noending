/** 东亚宽字符按 2 个宽度单位计，否则「80 个中文」会把表格撑破。 */
function widthOf(s: string): number {
  let w = 0;
  for (const ch of s) {
    const c = ch.codePointAt(0) ?? 0;
    const wide =
      (c >= 0x1100 && c <= 0x115f) ||
      c === 0x2329 || c === 0x232a ||
      (c >= 0x2e80 && c <= 0xa4cf && c !== 0x303f) ||
      (c >= 0xac00 && c <= 0xd7a3) ||
      (c >= 0xf900 && c <= 0xfaff) ||
      (c >= 0xfe30 && c <= 0xfe6f) ||
      (c >= 0xff00 && c <= 0xff60) ||
      (c >= 0xffe0 && c <= 0xffe6) ||
      (c >= 0x20000 && c <= 0x2fffd) ||
      (c >= 0x30000 && c <= 0x3fffd);
    w += wide ? 2 : 1;
  }
  return w;
}

/** 尾部省略：用在「靠前更重要」的文本上（标题）。 */
function ellipsisTail(text: string, max: number): string {
  if (widthOf(text) <= max) return text;
  const chars = [...text];
  let used = 0;
  let i = 0;
  for (; i < chars.length; i++) {
    const cw = widthOf(chars[i]);
    if (used + cw > max - 1) break;
    used += cw;
  }
  return chars.slice(0, i).join("").trimEnd() + "…";
}

/** 保头保尾、省中间：UUID / 超长目录名这种「两头都有信息」的字符串用。 */
function shrinkMiddle(text: string, max: number): string {
  if (text === "") return "";
  if (widthOf(text) <= max) return text;
  if (max <= 2) return "…";
  const chars = [...text];
  const budget = max - 1;                 // “…” 占 1 个宽度单位
  const headRoom = Math.ceil(budget / 2);
  const tailRoom = budget - headRoom;
  let head = 0;
  let used = 0;
  while (head < chars.length && used + widthOf(chars[head]) <= headRoom) {
    used += widthOf(chars[head]);
    head += 1;
  }
  let tail = 0;
  used = 0;
  while (tail < chars.length - head && used + widthOf(chars[chars.length - 1 - tail]) <= tailRoom) {
    used += widthOf(chars[chars.length - 1 - tail]);
    tail += 1;
  }
  return chars.slice(0, head).join("") + "…" + (tail > 0 ? chars.slice(chars.length - tail).join("") : "");
}

/**
 * 路径中段省略：末段目录名是识别工作目录的唯一凭据，必须保住。
 *
 * Windows 反斜杠与盘符（含 UNC `\\server\share\…`）按 Windows 规则切；
 * Unix 段名里合法的 `\` 不当分隔符（macOS 上 `my\dir` 是一个目录名）。
 */
export function ellipsisPathMiddle(path: string, max: number): string {
  const trimmed = path.trim();
  if (trimmed === "" || widthOf(trimmed) <= max) return trimmed;

  const rootMatch = /^([A-Za-z]:[\\/]|\\\\[^\\/]*[\\/]|\/)/.exec(trimmed);
  const root = rootMatch ? rootMatch[1] : "";
  // 盘符与 UNC 才两种分隔符通吃（Windows 本来就混用 / 和 \）；POSIX 路径里
  // `\` 是合法文件名字符，跟着当分隔符切会把 `my\dir` 拆成两段，编造出层级。
  const isWindowsPath = /^[A-Za-z]:[\\/]|\\\\/.test(trimmed);
  const segs = trimmed
    .slice(root.length)
    .split(isWindowsPath ? /[\\/]+/ : "/")
    .filter((s) => s.length > 0);
  if (segs.length === 0) return ellipsisTail(trimmed, max);

  const sep = isWindowsPath ? "\\" : "/";
  const tail = segs[segs.length - 1];
  const head = segs.slice(0, -1);
  // Unix 根 "/" 不携带身份信息，省掉它换宽度；盘符与 UNC 主机名要留。
  const keepRoot = root === "/" ? "" : root;

  // 只显示 head 的「连续后缀」：一旦某段太长放不下就停在那里，宁可少显示父目录，
  // 也不做跳跃式取段 —— 那样 `…` 就不再等于「这里省掉了相邻几段」，会误导识别。
  for (let k = head.length - 1; k >= 0; k--) {
    const parts = [...head.slice(head.length - k), tail];
    const candidate = `${keepRoot}…${sep}${parts.join(sep)}`;
    if (widthOf(candidate) <= max) return candidate;
  }

  // 连根前缀都放不下时，宁可丢根（最不携带身份的部分）也不要把盘符/主机名截断。
  const bare = `…${sep}${tail}`;
  if (keepRoot && widthOf(bare) <= max) return bare;

  // 末段本身太长：压末段，仍保头保尾，绝不做纯尾部省略。
  const prefix = `${keepRoot}…${sep}`;
  const room = max - widthOf(prefix);
  if (room >= 3) return prefix + shrinkMiddle(tail, room);
  return shrinkMiddle(trimmed, max);
}
