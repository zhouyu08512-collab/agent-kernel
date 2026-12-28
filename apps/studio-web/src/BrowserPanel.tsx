import { useCallback, useEffect, useId, useRef, useState } from "react";
import type { Message } from "./i18n.ts";
import { describeError, studioStore } from "./store";
import { joinText, say } from "./say.ts";
import { useText } from "./usePrefs.ts";

interface BrowserStatus {
  available: boolean;
  active: boolean;
  busy: boolean;
  session_id: string | null;
  headed: boolean;
  human_in_control: boolean;
  can_interact: boolean;
  last_stop: string | null;
}

interface Tokens {
  read_only: string | null;
  interact: string | null;
  admin: string | null;
}

interface PageState {
  url: string;
  title: string;
  loaded: boolean;
  frames_not_read: number;
  human_required: string[];
  popups: string[];
  dismissed_dialogs: string[];
}

interface PageElement {
  ref_id: string;
  role: string;
  accessible_name: string;
  value: string;
  disabled: boolean;
  checked: string | null;
}

interface Snapshot {
  snapshot_id: string;
  page: PageState;
  elements: PageElement[];
  truncated: boolean;
}

interface View {
  snapshot: Snapshot;
  image: string | null;
}

interface Verdict {
  level: string;
  verdict: "skipped" | "fail" | "baseline_saved" | "pass" | "changed";
  reason: string;
  issues: { kind: string; text: string }[];
  diff: { changed_pixels: number; changed_ratio: number; size_changed: boolean } | null;
  roi_png_base64: string[];
  native_webview: string;
  native_png_base64: string | null;
}

interface Props {
  active: boolean;
  threadId: string;
  revision: number;
  estopEngaged: boolean;
}

const STOP_TEXT: Record<string, Message> = {
  estop: "浏览器已关闭。",
  system_dialog: "检测到系统密码弹窗，浏览器已自动关闭。处理完弹窗后可以重新打开。",
  process_exited: "浏览器已退出。"
};

const HUMAN_TEXT: Record<string, Message> = {
  login: "登录",
  payment: "支付",
  captcha: "人机验证"
};

const FAIL_TEXT: Record<string, Message> = {
  blank_page: "页面是空白的。",
  native_blank: "页面在 Chrome 里正常，在桌面版使用的系统浏览器引擎里是空白的。",
  native_load_failed: "页面在 Chrome 里正常，在桌面版使用的系统浏览器引擎里打不开。",
  native_page_crashed: "页面在 Chrome 里正常，在桌面版使用的系统浏览器引擎里崩溃了。"
};

const NATIVE_TEXT: Record<string, Message> = {
  ok: "桌面版使用的系统浏览器引擎也能正常显示。",
  not_local: "只有本机地址的页面才会用系统浏览器引擎再检查一次。",
  not_available: "没有找到截图程序，未用系统浏览器引擎检查。",
  left_page: "页面自动跳转到了别处，系统浏览器引擎的检查没有结论。",
  timeout: "系统浏览器引擎打开页面超时，这项检查没有结论。",
  stopped: "系统浏览器引擎检查已中断。",
  snapshot_failed: "系统浏览器引擎没有返回画面，这项检查没有结论。"
};

const EDITABLE = new Set(["textbox", "searchbox", "spinbutton"]);

function describeVerdict(v: Verdict): string {
  switch (v.verdict) {
    case "skipped":
      return say("没有界面文件改动，已跳过。");
    case "baseline_saved":
      return say("已记下当前画面。改完代码再点一次，就能看到差别。");
    case "pass":
      return say("页面没有报错，画面和上次记下的一致。");
    case "fail":
      return FAIL_TEXT[v.reason] ? say(FAIL_TEXT[v.reason]) : say("页面有 {count} 个错误。", { count: v.issues.length });
    case "changed":
      return v.diff?.size_changed
        ? say("画面尺寸变了，无法逐点对比。")
        : say("画面有变化，占 {percent}%。", { percent: ((v.diff?.changed_ratio ?? 0) * 100).toFixed(2) });
  }
}

export function BrowserPanel({ active, threadId, revision, estopEngaged }: Props) {
  const { t, known } = useText();
  const [status, setStatus] = useState<BrowserStatus | null>(null);
  const [mine, setMine] = useState(true);
  const [held, setHeld] = useState<{ session: string; tokens: Tokens } | null>(null);
  const [view, setView] = useState<View | null>(null);
  const [verdict, setVerdict] = useState<Verdict | null>(null);
  const [url, setUrl] = useState("http://localhost:3000");
  const [drafts, setDrafts] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState("");
  const loadSeq = useRef(0);
  const fieldId = useId();

  const load = useCallback(async () => {
    const seq = ++loadSeq.current;
    try {
      const res = await studioStore.api<{
        browser: BrowserStatus;
        owned_by_active_thread: boolean;
      }>("/api/browser/status");
      if (seq !== loadSeq.current) return;
      setStatus(res.browser);
      setMine(res.owned_by_active_thread);
    } catch (err) {
      if (seq === loadSeq.current) setMessage(say("读取浏览器状态失败：{reason}", { reason: describeError(err) }));
    }
  }, []);

  useEffect(() => {
    if (active) void load();
  }, [active, threadId, revision, estopEngaged, load]);

  const running = status?.active ?? false;
  const tokens = running && held && held.session === status?.session_id ? held.tokens : null;
  const pageToken = tokens?.interact ?? tokens?.read_only ?? null;
  const human = status?.human_in_control ?? false;
  const shown = running && mine && !human && pageToken ? view : null;
  const needsHuman = shown?.snapshot.page.human_required ?? [];

  const post = <T,>(op: string, body: Record<string, unknown>) =>
    studioStore.api<T>(`/api/browser/${op}`, { method: "POST", body: JSON.stringify(body) });

  const gated = <T,>(op: string, body: Record<string, unknown>) =>
    studioStore.gatedPost<T>(`/api/browser/${op}`, body, () =>
      setMessage(t("等待你在对话区允许本次操作。"))
    );

  const run = async (action: () => Promise<string>) => {
    setBusy(true);
    setMessage("");
    try {
      setMessage(await action());
    } catch (err) {
      setMessage(describeError(err));
    } finally {
      setBusy(false);
      await load();
    }
  };

  const look = async (token: string | null) => {
    const res = await post<{ snapshot: Snapshot; screenshot_png_base64: string | null }>(
      "snapshot",
      { browser_token: token, screenshot: true }
    );
    setView({ snapshot: res.snapshot, image: res.screenshot_png_base64 });
    setDrafts({});
    setVerdict(null);
  };

  const open = (e: React.FormEvent) => {
    e.preventDefault();
    void run(async () => {
      if (running) {
        await gated("navigate", { browser_token: tokens?.interact, url });
        await look(pageToken);
        return "";
      }
      const res = await gated<{ session_id: string; tokens: Tokens }>("launch", { url });
      setHeld({ session: res.session_id, tokens: res.tokens });
      await look(res.tokens.read_only);
      return "";
    });
  };

  const act = (el: PageElement, action: "click" | "fill" | "select", value?: string) =>
    void run(async () => {
      await gated("interact", {
        browser_token: tokens?.interact,
        snapshot_id: view?.snapshot.snapshot_id,
        ref: el.ref_id,
        action,
        ...(value === undefined ? {} : { value })
      });
      await look(pageToken);
      return "";
    });

  const handOver = () =>
    void run(async () => {
      await post("handoff", { browser_token: tokens?.admin, step: "start" });
      setView(null);
      return "";
    });

  const resume = () =>
    void run(async () => {
      const res = await gated<{ tokens: Tokens }>("handoff", {
        browser_token: tokens?.admin,
        step: "resume"
      });
      const next = { ...res.tokens, admin: tokens?.admin ?? null };
      setHeld((h) => (h ? { ...h, tokens: next } : h));
      await look(next.read_only);
      return "";
    });

  const verify = (reset: boolean) =>
    void run(async () => {
      const res = await post<{ result: Verdict }>("verify", {
        browser_token: pageToken,
        set_baseline: reset
      });
      setVerdict(res.result);
      return "";
    });

  const shrink = () =>
    void run(async () => {
      await post("scope", { browser_token: tokens?.admin });
      setHeld((h) => (h ? { ...h, tokens: { ...h.tokens, interact: null } } : h));
      return t("已改为只能查看，点击和输入权限立即失效。");
    });

  const close = () =>
    void run(async () => {
      await post("close", {});
      setHeld(null);
      setView(null);
      setVerdict(null);
      return t("浏览器已关闭，临时资料已删除。");
    });

  const canAct = Boolean(tokens?.interact) && !busy && !estopEngaged;
  const canOpen =
    !busy && !estopEngaged && status !== null && status.available && (!running || canAct);

  return (
    <section className="inspector-card" aria-label={t("隔离浏览器")}>
      <h2 className="section-heading">{t("隔离浏览器")}</h2>
      <p className="diff-hint">
        {t("使用独立的临时资料打开网页，不读取你日常浏览器的登录信息、Cookie 和钥匙串。")}
      </p>
      {status && !status.available && (
        <p className="diff-hint" role="status">
          {t("没有找到 Chrome。安装 Google Chrome 后重启本应用即可使用。")}
        </p>
      )}
      {!running && status?.last_stop && STOP_TEXT[status.last_stop] && (
        <p className="diff-hint" role="status">
          {t(STOP_TEXT[status.last_stop])}
        </p>
      )}
      {!(running && (human || !mine || !tokens)) && (
        <form className="field-group" onSubmit={open}>
          <label htmlFor={`${fieldId}-url`}>{t("网址")}</label>
          <input
            id={`${fieldId}-url`}
            type="url"
            required
            autoComplete="off"
            spellCheck={false}
            value={url}
            onChange={(e) => setUrl(e.target.value)}
          />
          <button type="submit" className="btn" disabled={!canOpen}>
            {running ? t("转到") : t("打开")}
          </button>
        </form>
      )}
      {running && !mine && <p className="diff-hint">{t("浏览器正由另一个话题使用，这里只能关闭它。")}</p>}
      {running && mine && !tokens && !busy && (
        <p className="diff-hint">{t("界面刷新后不再持有这个浏览器的操作权限，请关闭后重新打开。")}</p>
      )}
      {running && mine && human && (
        <div className="field-group">
          <p className="diff-hint">
            {t("浏览器窗口已经打开，请在窗口里亲自操作。交还之前，搭档看不到页面，也不能操作。")}
          </p>
          <button type="button" className="btn" disabled={busy || !tokens} onClick={resume}>
            {t("我已完成，交还")}
          </button>
        </div>
      )}
      {message && (
        <p className="diff-hint" role="status">
          {message}
        </p>
      )}
      {shown && (
        <>
          <strong className="browser-title">{shown.snapshot.page.title || t("无标题页面")}</strong>
          <code className="lane-path">{shown.snapshot.page.url}</code>
          {shown.image && (
            <img
              className="browser-shot"
              src={`data:image/png;base64,${shown.image}`}
              width={1280}
              height={800}
              alt={t("网页截图：{page}", { page: shown.snapshot.page.title || shown.snapshot.page.url })}
            />
          )}
          {needsHuman.length > 0 && (
            <p className="diff-hint">
              {t("页面涉及{kinds}，需要你亲自操作。切换后页面会重新载入，已填的内容不保留。", {
                kinds: joinText(needsHuman.map((k) => known(HUMAN_TEXT[k] ?? k)), "、")
              })}
            </p>
          )}
          {shown.snapshot.page.dismissed_dialogs.length > 0 && (
            <p className="diff-hint">
              {t("页面弹出过提示，已自动取消：{prompts}", { prompts: joinText(shown.snapshot.page.dismissed_dialogs, "、") })}
            </p>
          )}
          {shown.snapshot.page.popups.length > 0 && (
            <p className="diff-hint">
              {t("页面打开了新窗口，不会自动跟进：{windows}", { windows: joinText(shown.snapshot.page.popups, "、") })}
            </p>
          )}
          {shown.snapshot.page.frames_not_read > 0 && (
            <p className="diff-hint">
              {t("有 {count} 个内嵌页面没有读取。", { count: shown.snapshot.page.frames_not_read })}
            </p>
          )}
          <details>
            <summary>{t("可操作的元素（{count}）", { count: shown.snapshot.elements.length })}</summary>
            <ul className="memory-list" role="list">
              {shown.snapshot.elements.map((el) => {
                const draft = drafts[el.ref_id] ?? el.value;
                const label = el.accessible_name || t("未命名");
                const typed = EDITABLE.has(el.role) || el.role === "combobox";
                return (
                  <li key={el.ref_id} className="browser-element">
                    <span className="browser-element-name">
                      <code>{el.ref_id}</code> {el.role} {label}
                      {el.checked === "true" ? t("（已选中）") : ""}
                    </span>
                    {typed && (
                      <input
                        aria-label={t("{label}的内容", { label })}
                        autoComplete="off"
                        disabled={!canAct || el.disabled}
                        value={draft}
                        onChange={(e) =>
                          setDrafts((d) => ({ ...d, [el.ref_id]: e.target.value }))
                        }
                      />
                    )}
                    <button
                      type="button"
                      className="btn-mini"
                      aria-label={typed ? t("填入{label}", { label }) : t("点击{label}", { label })}
                      disabled={!canAct || el.disabled}
                      onClick={() =>
                        typed
                          ? act(el, el.role === "combobox" ? "select" : "fill", draft)
                          : act(el, "click")
                      }
                    >
                      {typed ? t("填入") : t("点击")}
                    </button>
                  </li>
                );
              })}
            </ul>
            {shown.snapshot.truncated && <p className="diff-hint">{t("页面太长，只列出前面一部分。")}</p>}
          </details>
        </>
      )}
      {verdict && shown && (
        <div>
          <span
            className={`badge ${
              verdict.verdict === "fail" ? "danger" : verdict.verdict === "changed" ? "warn" : "ok"
            }`}
          >
            {verdict.level}
          </span>{" "}
          <span role="status">{describeVerdict(verdict)}</span>
          {verdict.verdict !== "fail" && NATIVE_TEXT[verdict.native_webview] && (
            <p className="diff-hint">{t(NATIVE_TEXT[verdict.native_webview])}</p>
          )}
          {verdict.native_png_base64 && (
            <details>
              <summary>{t("查看系统浏览器引擎的画面")}</summary>
              <img
                className="browser-shot"
                src={`data:image/png;base64,${verdict.native_png_base64}`}
                width={1280}
                height={800}
                alt={t("系统浏览器引擎的画面：{page}", { page: shown.snapshot.page.title || shown.snapshot.page.url })}
              />
            </details>
          )}
          {verdict.issues.length > 0 && (
            <ul className="diff-plain-list">
              {verdict.issues.map((issue, i) => (
                <li key={i}>
                  <code>{issue.text}</code>
                </li>
              ))}
            </ul>
          )}
          <div className="browser-rois">
            {verdict.roi_png_base64.map((png, i) => (
              <img key={i} src={`data:image/png;base64,${png}`} alt={t("变化区域 {number}", { number: i + 1 })} />
            ))}
          </div>
        </div>
      )}
      {running && (
        <div className="diff-actions">
          {shown && (
            <>
              <button
                type="button"
                className="btn-mini"
                disabled={busy}
                onClick={() =>
                  void run(async () => {
                    await look(pageToken);
                    return "";
                  })
                }
              >
                {t("刷新画面")}
              </button>
              <button
                type="button"
                className="btn-mini"
                disabled={busy}
                onClick={() => verify(false)}
              >
                {t("检查页面")}
              </button>
              {verdict?.verdict === "changed" && (
                <button
                  type="button"
                  className="btn-mini"
                  disabled={busy}
                  onClick={() => verify(true)}
                >
                  {t("以当前画面为准")}
                </button>
              )}
              <button
                type="button"
                className="btn-mini"
                disabled={busy || estopEngaged}
                onClick={handOver}
              >
                {t("由我来操作")}
              </button>
              {tokens?.interact && (
                <button type="button" className="btn-mini" disabled={busy} onClick={shrink}>
                  {t("改为只能查看")}
                </button>
              )}
            </>
          )}
          <button type="button" className="btn-mini" onClick={close}>
            {t("关闭浏览器")}
          </button>
        </div>
      )}
    </section>
  );
}
