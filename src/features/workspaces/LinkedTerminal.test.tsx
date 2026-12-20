import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { createMobileApi } from "../../mobile/api";
import { MobileError, type Session } from "../../mobile/contracts";
import LinkedTerminal from "./LinkedTerminal";

vi.hoisted(() => vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null));
vi.mock("@xterm/addon-webgl", () => ({ WebglAddon: class { constructor() { throw Error("DOM renderer"); } } }));
vi.mock("../../api", () => ({ api: {} }));
vi.mock("../../components/Toast", () => ({ showToast: vi.fn() }));
beforeEach(() => {
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  vi.stubGlobal("matchMedia", () => ({
    matches: false, addListener() {}, removeListener() {},
    addEventListener() {}, removeEventListener() {},
  }));
  vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(320);
  vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(20);
});
afterEach(() => { cleanup(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });

const session = { id: "chat" } as Session;
const frame = {
  terminal_id: "pty", session_id: "chat", managed: false, writing: false, live: true, input_revision: 1,
  identity_revision: 4, rows: 24, cols: 80, output_offset: 5, scrollback: btoa("hello"),
};

it("renders raw output once and sends ordered terminal keys scoped to the grant and input revision", async () => {
  const next = "/terminals/pty?offset=5&identity=4";
  const send = vi.fn(async (route: string, _body?: unknown, _device?: string) => {
    if (route === "/sessions/chat/terminal") return frame;
    if (route === "/terminals/pty/input") return { accepted: true };
    if (route === next) return { ...frame, scrollback: btoa("!"), output_offset: 6 };
    return { ...frame, scrollback: "", output_offset: 6 };
  });
  const api = createMobileApi(<T,>(...args: Parameters<typeof send>) => send(...args) as Promise<T>, "https://peer.test").forDevice!("grant");
  const onError = vi.fn();
  const view = render(<LinkedTerminal api={api} session={session} onError={onError} online />);
  await screen.findByRole("button", { name: "开启自动托管" });
  expect(view.container.textContent).toContain("hello");
  const input = screen.getByLabelText("终端输入");
  fireEvent.keyDown(input, { key: "Enter", keyCode: 13 });
  await waitFor(() => expect(send).toHaveBeenCalledWith("/terminals/pty/input", {
    identity_revision: 4, input_revision: 1, data: "\r", binary: false,
  }, "grant"));
  await waitFor(() => expect(view.container.textContent).toContain("hello!"));
  view.rerender(<LinkedTerminal api={api} session={session} onError={onError} online={false} />);
  fireEvent.keyDown(input, { key: "Enter", keyCode: 13 });
  expect(send.mock.calls.filter(([route]) => route.endsWith("/input"))).toHaveLength(1);
  expect(onError).not.toHaveBeenCalled();
});

it("takes over only the selected terminal and clears the mirror on revoked access", async () => {
  let revoked = false;
  let managed = true;
  const onError = vi.fn();
  const send = vi.fn(async (route: string, _body?: unknown, _device?: string) => {
    if (revoked) throw new MobileError("授权失效", 401);
    if (route.endsWith("/managed")) { managed = false; return { managed }; }
    return { ...frame, managed, input_revision: managed ? 1 : 2, scrollback: route.includes("?") ? "" : frame.scrollback };
  });
  const api = createMobileApi(<T,>(...args: Parameters<typeof send>) => send(...args) as Promise<T>, "https://peer.test").forDevice!("grant");
  const view = render(<LinkedTerminal api={api} session={session} onError={onError} online />);
  fireEvent.click(await screen.findByRole("button", { name: "接管终端" }));
  await screen.findByRole("button", { name: "开启自动托管" });
  expect(send).toHaveBeenCalledWith("/terminals/pty/managed", expect.objectContaining({ managed: false, identity_revision: 4 }), "grant");
  revoked = true;
  await screen.findByText("授权失效", { exact: false });
  await waitFor(() => expect(view.container.textContent).not.toContain("hello"));
  expect(onError).toHaveBeenCalledTimes(1);
});
