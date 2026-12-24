import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";

// Reveal prose on Unicode grapheme boundaries, but never present half a code
// fence/table. Offsets refer to the original Markdown, not rendered HTML.
export function revealStops(text: string): number[] {
  const stops: number[] = [];
  const Segmenter = (Intl as typeof Intl & {
    Segmenter?: new (locale?: string, options?: { granularity: string }) => {
      segment(value: string): Iterable<{ segment: string }>;
    };
  }).Segmenter;
  const segmenter = Segmenter ? new Segmenter(undefined, { granularity: "grapheme" }) : null;
  const lines = text.match(/[^\n]*\n|[^\n]+$/g) ?? [];
  let offset = 0;
  const tableRule = (line: string) => /^\s*\|?\s*:?-{3,}:?\s*(?:\|\s*:?-{3,}:?\s*)+\|?\s*$/.test(line);
  for (let i = 0; i < lines.length; i++) {
    let block = lines[i];
    const fence = /^ {0,3}(`{3,}|~{3,})/.exec(block);
    if (fence) {
      const close = new RegExp(`^ {0,3}${fence[1][0]}{${fence[1].length},}\\s*$`);
      while (i + 1 < lines.length) {
        const line = lines[++i];
        block += line;
        if (close.test(line)) break;
      }
    } else if (block.includes("|") && tableRule(lines[i + 1] ?? "")) {
      block += lines[++i];
      while (i + 1 < lines.length && lines[i + 1].trim() && lines[i + 1].includes("|")) block += lines[++i];
    } else if (/^(?: {4}|\t)\S/.test(block)) {
      while (i + 1 < lines.length && /^(?: {4}|\t)|^\s*$/.test(lines[i + 1])) block += lines[++i];
    } else {
      for (const part of segmenter ? segmenter.segment(block) : Array.from(block, segment => ({ segment }))) {
        offset += part.segment.length;
        stops.push(offset);
      }
      continue;
    }
    offset += block.length;
    stops.push(offset);
  }
  return stops;
}

const MOTION_QUERY = "(prefers-reduced-motion: reduce)";

export function useMessageReveal(text: string, identity: string, enabled: boolean, onReveal?: () => void) {
  const [reduced, setReduced] = useState(() => enabled && !!window.matchMedia?.(MOTION_QUERY).matches);
  const [progress, setProgress] = useState({ identity, text, shown: enabled && !reduced ? 0 : text.length });
  const previous = useRef(progress);
  const notify = useRef(onReveal);
  const interval = useRef<number>();
  const stops = useMemo(() => enabled ? revealStops(text) : [], [text, enabled]);
  const continuing = progress.identity === identity && text.startsWith(progress.text);
  const shown = !enabled || reduced ? text.length : continuing ? progress.shown : 0;
  const revealing = shown < text.length;
  const visible = text.slice(0, shown);

  useLayoutEffect(() => { notify.current = onReveal; });
  useEffect(() => {
    if (!enabled) return;
    const media = window.matchMedia?.(MOTION_QUERY);
    if (!media) return;
    const change = () => setReduced(media.matches);
    change();
    media.addEventListener("change", change);
    return () => media.removeEventListener("change", change);
  }, [enabled]);

  useLayoutEffect(() => {
    const old = previous.current;
    let count = old.identity === identity && text.startsWith(old.text) ? old.shown : 0;
    if (!enabled || reduced) count = text.length;
    const publish = (shown: number) => {
      const next = { identity, text, shown };
      previous.current = next;
      setProgress(next);
    };
    if (old.identity !== identity || old.text !== text || old.shown !== count) publish(count);
    if (count >= text.length) return;
    let index = stops.findIndex(stop => stop > count);
    // Same cadence for intermediate and final replies. Long replies accelerate
    // to finish within ~2.4 s instead of forcing the reader to wait minutes.
    const stride = Math.max(4, Math.ceil(stops.length / 150));
    const timer = window.setInterval(() => {
      index = Math.min(stops.length, index + stride);
      publish(stops[index - 1] ?? text.length);
      if (index === stops.length) window.clearInterval(timer);
    }, 16);
    interval.current = timer;
    return () => { window.clearInterval(timer); interval.current = undefined; };
  }, [text, identity, enabled, reduced, stops]);

  useLayoutEffect(() => {
    if (enabled && visible.length > 0) notify.current?.();
  }, [visible, identity, enabled]);

  const finish = () => {
    window.clearInterval(interval.current);
    interval.current = undefined;
    const next = { identity, text, shown: text.length };
    previous.current = next;
    setProgress(next);
  };
  return { visible, revealing, finish };
}
