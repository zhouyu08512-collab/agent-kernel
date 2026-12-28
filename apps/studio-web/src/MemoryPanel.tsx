import React, { useCallback, useEffect, useId, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { CustomSelect } from "./CustomSelect";
import type { Message } from "./i18n.ts";
import { HubFold, HubHead, HubSection, HubTabs } from "./hubKit.tsx";
import { Icon } from "./icons";
import { externalSourceLabel, McpMemoryProposals } from "./McpMemoryProposals";
import { fill } from "./panelText.tsx";
import { studioStore } from "./store";
import { localTime } from "./say.ts";
import { usePrefs, useText } from "./usePrefs.ts";

type Kind = "user_rule" | "hard_veto" | "verified_fact" | "preference" | "owner_card";
type Trust = "read_write" | "read_only" | "deny";

interface MemoryDetail {
  item_id: string;
  repo_id: string;
  kind: Kind;
  entity_key: string;
  body: string;
  source_ref: string;
  created_at_ms: number;
  expires_at_ms: number | null;
  superseded_by: string | null;
}

interface DeletionAudit {
  item_id: string;
  repo_id: string;
  deleted_at_ms: number;
  reason: string;
  body_sha256: string | null;
}

interface OtherRepo {
  repo_id: string;
  trust_state: Trust;
  whitelisted: boolean;
}

interface Overview {
  repo_id: string;
  trust_state: Trust;
  personalization_enabled: boolean;
  items: MemoryDetail[];
  deletion_audits: DeletionAudit[];
  other_repos: OtherRepo[];
  mirror: { dir: string; exists: boolean };
  now_ms: number;
}

interface TraceEntry {
  item_id: string;
  repo_id: string;
  kind: Kind;
  entity_key: string;
  body: string | null;
  rank: number;
  outcome: "standing" | "recalled" | "ignored";
  reason: string;
  source_ref?: string;
}

interface ImportResult {
  source_repo_id: string;
  bundle_sha256: string;
  imported: string[];
  skipped: string[];
  rejected: { item_id: string; error: string }[];
  pending_confirmation: { item_id: string; requested_kind: Kind }[];
  method_packs_staged: string[];
}

const KIND_LABEL: Record<Kind, Message> = {
  hard_veto: "否决项",
  user_rule: "项目规则",
  verified_fact: "已验证事实",
  preference: "个人偏好",
  owner_card: "负责人卡",
};

const TRUST_LABEL: Record<Trust, Message> = {
  read_write: "可读写",
  read_only: "只读",
  deny: "拒绝",
};

const REASON_LABEL: Record<string, Message> = {
  always_injected: "每轮都会注入",
  matched: "命中本次查询",
  ttl_expired: "已过期（TTL）",
  superseded: "已被新版本替代",
  hard_veto_excluded: "被否决项排除",
  repo_trust_denied: "所在项目信任为「拒绝」",
  cross_repo_not_whitelisted: "其他项目，未加入白名单",
};

const PENDING_PREFIX = "import-pending:";
const OWNER_CARD_ID = "owner-card";

function pendingKind(item: MemoryDetail): Kind | null {
  if (!item.source_ref.startsWith(PENDING_PREFIX)) return null;
  const k = item.source_ref.slice(PENDING_PREFIX.length).split(":")[0];
  return k === "hard_veto" || k === "user_rule" ? k : null;
}

function errorText(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

type View = "core" | "map";

export function MemoryPanel({ estopEngaged }: { estopEngaged: boolean }): React.ReactElement {
  const { t } = useText();
  const state = useSyncExternalStore(studioStore.subscribe, studioStore.getSnapshot);
  const [overview, setOverview] = useState<Overview | null>(null);
  const [view, setView] = useState<View>("core");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const ids = useId();

  const load = useCallback(async () => {
    try {
      const res = await studioStore.api<Overview>("/api/memory/overview");
      setOverview(res);
      setError(null);
    } catch (err) {
      setError(errorText(err));
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load, state.memoryItems, state.activeWorkspaceId]);

  const run = async (action: () => Promise<unknown>) => {
    setBusy(true);
    setError(null);
    try {
      await action();
      await load();
      await studioStore.refreshMemory("");
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  };

  const post = (path: string, body: unknown) =>
    studioStore.api(path, { method: "POST", body: JSON.stringify(body) });

  const active = useMemo(
    () => (overview?.items ?? []).filter((i) => !i.superseded_by),
    [overview]
  );
  const ownerCard = active.find((i) => i.kind === "owner_card");
  const readOnly = overview?.trust_state !== "read_write";

  return (
    <>
      <HubHead name={t("记忆")} note={t("项目规则、否决项、事实和偏好，存在本机，对话时按需带入")}>
        <HubTabs<View>
          value={view}
          onChange={setView}
          label={t("记忆视图")}
          tabs={[
            { id: "core", label: t("核心记忆") },
            { id: "map", label: t("记忆地图") }
          ]}
        />
      </HubHead>
      {error && (
        <p role="alert" className="pc-error">
          {error}
        </p>
      )}
      {view === "core" ? (
        <div id="hub-panel-core" role="tabpanel" aria-labelledby="hub-tab-core" className="hub-stack">
          <MemoryList items={active} readOnly={readOnly || busy || estopEngaged} run={run} post={post} />
          <div className="hub-folds">
            <McpMemoryProposals estopEngaged={estopEngaged} readOnly={readOnly} />
            <HubFold title={t("召回溯源")}>
              <RecallTrace />
            </HubFold>
            <HubFold title={t("负责人卡")}>
              <OwnerCardEditor
                card={ownerCard}
                disabled={readOnly || busy || estopEngaged}
                onSave={(body) =>
                  run(() =>
                    post("/api/memory/add", {
                      item_id: ownerCard?.item_id ?? OWNER_CARD_ID,
                      kind: "owner_card",
                      entity_key: "owner",
                      body,
                    })
                  )
                }
              />
            </HubFold>
            <HubFold title={t("信任与个性化")}>
              {overview && (
                <p className="hub-meta">
                  {t("项目仓")} {overview.repo_id} · {t("只读镜像")}{" "}
                  {overview.mirror.exists ? t("{dir}/（0444）", { dir: overview.mirror.dir }) : t("尚未生成")}
                </p>
              )}
              <fieldset className="hub-choice" disabled={busy || estopEngaged}>
                <legend>{t("本项目的记忆信任")}</legend>
                {(Object.keys(TRUST_LABEL) as Trust[]).map((level) => (
                  <label key={level} className="checkbox-row">
                    <input
                      type="radio"
                      name={`${ids}-trust`}
                      checked={overview?.trust_state === level}
                      onChange={() => void run(() => post("/api/memory/trust", { trust_state: level }))}
                    />
                    <span>{t(TRUST_LABEL[level])}</span>
                  </label>
                ))}
              </fieldset>
              <label className="checkbox-row">
                <input
                  type="checkbox"
                  checked={state.partnerState.personalization_enabled}
                  disabled={busy}
                  onChange={(e) =>
                    void run(() =>
                      studioStore.updatePartnerPreferences({ personalization_enabled: e.target.checked })
                    )
                  }
                />
                <span>{t("对话时注入个人偏好和负责人卡（关闭后只保留否决项、规则和事实）")}</span>
              </label>
            </HubFold>
            <HubFold title={t("跨项目读取白名单")} count={overview?.other_repos.filter((r) => r.whitelisted).length}>
              <CrossRepo repos={overview?.other_repos ?? []} disabled={busy || estopEngaged} run={run} post={post} />
            </HubFold>
            <HubFold title={t("导出与离线导入")}>
              <PortableTransfer disabled={busy || estopEngaged} onImported={load} />
            </HubFold>
            <HubFold title={t("删除审计")} count={overview?.deletion_audits.length}>
              <DeletionAudits audits={overview?.deletion_audits ?? []} />
            </HubFold>
          </div>
        </div>
      ) : (
        <div id="hub-panel-map" role="tabpanel" aria-labelledby="hub-tab-map" className="hub-stack">
          {overview && <MemoryGraph items={overview.items} />}
          <HubSection title={t("时间线")}>{overview && <MemoryTimeline overview={overview} />}</HubSection>
        </div>
      )}
    </>
  );
}

function CrossRepo({
  repos,
  disabled,
  run,
  post,
}: {
  repos: OtherRepo[];
  disabled: boolean;
  run: (a: () => Promise<unknown>) => Promise<void>;
  post: (path: string, body: unknown) => Promise<unknown>;
}): React.ReactElement {
  const { t } = useText();
  if (repos.length === 0) return <p className="memory-muted">{t("没有其他已登记的项目。")}</p>;
  return (
    <ul className="hub-plain" role="list">
      {repos.map((r) => (
        <li key={r.repo_id}>
          <label className="checkbox-row">
            <input
              type="checkbox"
              checked={r.whitelisted}
              disabled={disabled}
              onChange={(e) =>
                void run(() => post("/api/memory/cross-repo", { target_repo_id: r.repo_id, allow: e.target.checked }))
              }
            />
            <span>
              {fill(t("允许读取 {repo}（对方信任：{trust}）"), {
                repo: <code>{r.repo_id}</code>,
                trust: t(TRUST_LABEL[r.trust_state])
              })}
            </span>
          </label>
        </li>
      ))}
    </ul>
  );
}

function DeletionAudits({ audits }: { audits: DeletionAudit[] }): React.ReactElement {
  const { t } = useText();
  return (
    <>
      <p className="memory-muted">{t("只保留脱敏信息：条目 ID、原因、时间和正文摘要，正文已物理删除。")}</p>
      {audits.length === 0 ? (
        <p className="memory-muted">{t("暂无删除记录。")}</p>
      ) : (
        <div className="memory-table-wrap">
          <table className="memory-table">
            <thead>
              <tr>
                <th scope="col">{t("条目")}</th>
                <th scope="col">{t("原因")}</th>
                <th scope="col">{t("时间")}</th>
                <th scope="col">{t("正文摘要")}</th>
              </tr>
            </thead>
            <tbody>
              {audits
                .slice()
                .reverse()
                .map((a, i) => (
                  <tr key={`${a.item_id}-${a.deleted_at_ms}-${i}`}>
                    <td>
                      <code>{a.item_id}</code>
                    </td>
                    <td>{a.reason}</td>
                    <td>{localTime(a.deleted_at_ms, { hour12: false })}</td>
                    <td>
                      <code title={a.body_sha256 ?? ""}>{a.body_sha256 ? a.body_sha256.slice(0, 12) : t("（旧记录无摘要）")}</code>
                    </td>
                  </tr>
                ))}
            </tbody>
          </table>
        </div>
      )}
    </>
  );
}

function MemoryList({
  items,
  readOnly,
  run,
  post,
}: {
  items: MemoryDetail[];
  readOnly: boolean;
  run: (a: () => Promise<unknown>) => Promise<void>;
  post: (path: string, body: unknown) => Promise<unknown>;
}): React.ReactElement {
  const { t } = useText();
  const { lang } = usePrefs();
  const [query, setQuery] = useState("");
  const [kind, setKind] = useState<Kind>("verified_fact");
  const [entity, setEntity] = useState("");
  const [body, setBody] = useState("");
  const ids = useId();
  const q = query.trim().toLowerCase();
  const shown = items.filter(
    (i) => i.kind !== "owner_card" && (!q || `${i.entity_key} ${i.body}`.toLowerCase().includes(q))
  );

  const submit = (e: React.FormEvent) => {
    e.preventDefault();
    if (!entity.trim() || !body.trim()) return;
    void run(async () => {
      await post("/api/memory/add", {
        item_id: `mem-${Date.now()}`,
        kind,
        entity_key: entity.trim(),
        body: body.trim(),
      });
      setEntity("");
      setBody("");
    });
  };

  return (
    <>
      <div className="hub-bar hub-bar-ruled">
        <div className="hub-search">
          <Icon name="search" size={14} />
          <input
            id={`${ids}-q`}
            className="hub-input"
            type="search"
            aria-label={t("筛选")}
            placeholder={t("按主题或内容筛选记忆…")}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
        </div>
      </div>
      <form className="hub-bar hub-bar-ruled memory-add" onSubmit={submit}>
        <CustomSelect
          id={`${ids}-kind`}
          ariaLabel={t("类型")}
          value={kind}
          onChange={setKind}
          options={(["verified_fact", "user_rule", "hard_veto", "preference"] as Kind[]).map((k) => ({
            value: k,
            label: t(KIND_LABEL[k])
          }))}
        />
        <input
          id={`${ids}-entity`}
          className="hub-input memory-topic"
          aria-label={lang === "en" ? "Topic" : t("主题")}
          placeholder={lang === "en" ? "Topic" : t("主题")}
          value={entity}
          onChange={(e) => setEntity(e.target.value)}
          required
        />
        <textarea
          id={`${ids}-body`}
          className="hub-input"
          rows={1}
          aria-label={t("内容")}
          placeholder={t("添加项目记忆…")}
          value={body}
          onChange={(e) => setBody(e.target.value)}
          required
        />
        <button type="submit" className="btn btn-primary" disabled={readOnly}>
          {t("记入项目记忆")}
        </button>
      </form>
      <section className="hub-section">
      <h3 className="hub-label">{t("核心记忆条目 ({count})", { count: shown.length })}</h3>
      {shown.length === 0 && (
        <p className="hub-empty">{q ? t("没有符合的记忆。") : t("暂无核心记忆，可在上方记下关键决定和长期约定。")}</p>
      )}
      <ul className={shown.length > 0 ? "hub-list" : "hub-plain"} role="list">
        {shown.map((it) => {
          const pending = pendingKind(it);
          return (
            <li key={it.item_id} className="hub-item" data-kind={it.kind}>
              <div className="hub-item-title">
                <strong className="memory-entity">{it.entity_key}</strong>
                <span className={`badge memory-kind-${it.kind}`}>{t(KIND_LABEL[it.kind])}</span>
              </div>
              <p className="memory-body">{it.body}</p>
              <p className="hub-meta">
                {t("来源 {source} · {time}", { source: it.source_ref, time: localTime(it.created_at_ms, { hour12: false }) })}
              </p>
              {externalSourceLabel(it.source_ref) && (
                <span className="memory-pending">{externalSourceLabel(it.source_ref)}</span>
              )}
              {pending && (
                <p className="memory-pending">
                  {t("导入的{kind}，确认前只作为事实使用，不会进入每轮约束。", { kind: t(KIND_LABEL[pending]) })}
                </p>
              )}
              <div className="memory-actions">
                {pending && (
                  <button
                    type="button"
                    className="btn btn-primary hub-btn"
                    disabled={readOnly}
                    onClick={() =>
                      void run(() =>
                        post("/api/memory/add", {
                          item_id: it.item_id,
                          kind: pending,
                          entity_key: it.entity_key,
                          body: it.body,
                        })
                      )
                    }
                  >
                    {t("确认为{kind}", { kind: t(KIND_LABEL[pending]) })}
                  </button>
                )}
                {it.kind !== "hard_veto" && !pending && (
                  <button
                    type="button"
                    className="btn hub-btn"
                    disabled={readOnly}
                    title={t("以同一主题新建否决项；该主题的事实将不再被召回")}
                    onClick={() =>
                      void run(() =>
                        post("/api/memory/add", {
                          item_id: `veto-${Date.now()}`,
                          kind: "hard_veto",
                          entity_key: it.entity_key,
                          body: t("不要采用：{body}", { body: it.body }),
                        })
                      )
                    }
                  >
                    {t("存为否决项")}
                  </button>
                )}
                <button
                  type="button"
                  className="btn hub-btn hub-btn-danger"
                  disabled={readOnly}
                  onClick={() => {
                    if (!window.confirm(t("物理删除「{name}」？正文和索引会被擦除，只留脱敏审计。", { name: it.entity_key }))) return;
                    void run(() => post("/api/memory/unsay", { item_id: it.item_id, reason: "user_ui_unsay" }));
                  }}
                >
                  {t("物理删除")}
                </button>
              </div>
            </li>
          );
        })}
      </ul>
      </section>
    </>
  );
}

function MemoryTimeline({ overview }: { overview: Overview }): React.ReactElement {
  const { t } = useText();
  const { lang } = usePrefs();
  const events = useMemo(() => {
    const out: { at: number; key: string; label: string; detail: string; tone: string }[] = [];
    for (const it of overview.items) {
      out.push({
        at: it.created_at_ms,
        key: `c-${it.item_id}`,
        label: t("写入{kind}", { kind: t(KIND_LABEL[it.kind]) }),
        detail: t("{name}：{text}", { name: it.entity_key, text: it.body }),
        tone: it.superseded_by ? "superseded" : it.kind,
      });
      if (it.expires_at_ms) {
        out.push({
          at: it.expires_at_ms,
          key: `e-${it.item_id}`,
          label: it.expires_at_ms < overview.now_ms ? t("已过期") : t("将过期"),
          detail: it.entity_key,
          tone: "expired",
        });
      }
    }
    for (const a of overview.deletion_audits) {
      out.push({
        at: a.deleted_at_ms,
        key: `d-${a.item_id}-${a.deleted_at_ms}`,
        label: lang === "en" ? "Deleted for good" : t("物理删除"),
        detail: t("{item}（{reason}）", { item: a.item_id, reason: a.reason }),
        tone: "deleted",
      });
    }
    return out.sort((x, y) => y.at - x.at);
  }, [overview, t, lang]);
  const superseded = new Map(overview.items.filter((i) => i.superseded_by).map((i) => [i.item_id, i.superseded_by]));
  if (events.length === 0) return <p className="memory-muted">{t("还没有记忆事件。")}</p>;
  return (
    <ol className="memory-timeline">
      {events.map((e) => (
        <li key={e.key} data-tone={e.tone}>
          <time dateTime={new Date(e.at).toISOString()}>{localTime(e.at, { hour12: false })}</time>
          <strong>{e.label}</strong>
          <span className="memory-body">{e.detail}</span>
          {e.key.startsWith("c-") && superseded.get(e.key.slice(2)) && (
            <span className="memory-muted">{t("已被 {id} 替代", { id: superseded.get(e.key.slice(2)) ?? "" })}</span>
          )}
        </li>
      ))}
    </ol>
  );
}

interface GraphNode {
  id: string;
  label: string;
  kind: Kind;
  superseded: boolean;
  x: number;
  y: number;
}

interface GraphEdge {
  from: string;
  to: string;
  type: "entity" | "supersedes" | "veto";
}

function buildGraph(items: MemoryDetail[]): { nodes: GraphNode[]; edges: GraphEdge[] } {
  const nodes: GraphNode[] = items.map((it, i) => {
    const angle = (i / Math.max(1, items.length)) * Math.PI * 2;
    return {
      id: it.item_id,
      label: it.entity_key,
      kind: it.kind,
      superseded: !!it.superseded_by,
      x: Math.cos(angle) * 160,
      y: Math.sin(angle) * 160,
    };
  });
  const edges: GraphEdge[] = [];
  const byEntity = new Map<string, MemoryDetail[]>();
  for (const it of items) {
    byEntity.set(it.entity_key, [...(byEntity.get(it.entity_key) ?? []), it]);
    if (it.superseded_by) edges.push({ from: it.superseded_by, to: it.item_id, type: "supersedes" });
  }
  for (const group of byEntity.values()) {
    const vetoes = group.filter((g) => g.kind === "hard_veto");
    for (const v of vetoes) {
      for (const g of group) if (g.item_id !== v.item_id) edges.push({ from: v.item_id, to: g.item_id, type: "veto" });
    }
    for (let i = 1; i < group.length; i += 1) {
      const a = group[i - 1];
      const b = group[i];
      if (a.kind !== "hard_veto" && b.kind !== "hard_veto" && a.superseded_by !== b.item_id && b.superseded_by !== a.item_id) {
        edges.push({ from: a.item_id, to: b.item_id, type: "entity" });
      }
    }
  }
  const index = new Map(nodes.map((n) => [n.id, n]));
  for (let step = 0; step < 220; step += 1) {
    for (const a of nodes) {
      let fx = -a.x * 0.01;
      let fy = -a.y * 0.01;
      for (const b of nodes) {
        if (a === b) continue;
        const dx = a.x - b.x;
        const dy = a.y - b.y;
        const d2 = Math.max(dx * dx + dy * dy, 25);
        fx += (dx / d2) * 900;
        fy += (dy / d2) * 900;
      }
      a.x += Math.max(-8, Math.min(8, fx));
      a.y += Math.max(-8, Math.min(8, fy));
    }
    for (const e of edges) {
      const a = index.get(e.from);
      const b = index.get(e.to);
      if (!a || !b) continue;
      const dx = b.x - a.x;
      const dy = b.y - a.y;
      const d = Math.max(Math.hypot(dx, dy), 1);
      const pull = (d - 70) * 0.02;
      a.x += (dx / d) * pull;
      a.y += (dy / d) * pull;
      b.x -= (dx / d) * pull;
      b.y -= (dy / d) * pull;
    }
  }
  return { nodes, edges };
}

function resolveColor(host: HTMLElement, name: string, fallback: string): string {
  const probe = document.createElement("span");
  probe.style.color = `var(${name}, ${fallback})`;
  probe.style.display = "none";
  host.appendChild(probe);
  const value = getComputedStyle(probe).color;
  probe.remove();
  return value || fallback;
}

function fitCamera(nodes: GraphNode[], w: number, h: number): { x: number; y: number; scale: number } {
  if (nodes.length === 0) return { x: 0, y: 0, scale: 1 };
  const xs = nodes.map((n) => n.x);
  const ys = nodes.map((n) => n.y);
  const [minX, maxX, minY, maxY] = [Math.min(...xs), Math.max(...xs), Math.min(...ys), Math.max(...ys)];
  const pad = 48;
  const scale = Math.min(2, Math.max(0.25, Math.min((w - pad * 2) / Math.max(maxX - minX, 1), (h - pad * 2) / Math.max(maxY - minY, 1))));
  return { x: -(minX + maxX) / 2, y: -(minY + maxY) / 2, scale };
}

function MemoryGraph({ items }: { items: MemoryDetail[] }): React.ReactElement {
  const { t } = useText();
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const graph = useMemo(() => buildGraph(items), [items]);
  const camera = useRef({ x: 0, y: 0, scale: 1 });
  const drag = useRef<{ x: number; y: number } | null>(null);
  const [hover, setHover] = useState<GraphNode | null>(null);
  const [size, setSize] = useState({ w: 300, h: 300 });

  useEffect(() => {
    const el = canvasRef.current;
    if (!el) return;
    const ro = new ResizeObserver(() => {
      setSize({ w: Math.max(120, el.clientWidth), h: Math.max(120, el.clientHeight) });
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  useEffect(() => {
    camera.current = fitCamera(graph.nodes, size.w, size.h);
  }, [graph, size.w, size.h]);

  const toScreen = useCallback(
    (n: { x: number; y: number }) => ({
      x: size.w / 2 + (n.x + camera.current.x) * camera.current.scale,
      y: size.h / 2 + (n.y + camera.current.y) * camera.current.scale,
    }),
    [size]
  );

  const draw = useCallback(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const dpr = window.devicePixelRatio || 1;
    canvas.width = Math.round(size.w * dpr);
    canvas.height = Math.round(size.h * dpr);
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, size.w, size.h);
    const colors = {
      text: resolveColor(canvas.parentElement ?? canvas, "--gb-ink", "#111"),
      muted: resolveColor(canvas.parentElement ?? canvas, "--gb-ink-sec", "#666"),
      border: resolveColor(canvas.parentElement ?? canvas, "--gb-border-strong", "#ccc"),
      danger: resolveColor(canvas.parentElement ?? canvas, "--gb-danger", "#b91c1c"),
      brand: resolveColor(canvas.parentElement ?? canvas, "--gb-ink", "#1d4ed8"),
      ok: resolveColor(canvas.parentElement ?? canvas, "--gb-success", "#15803d"),
      warn: resolveColor(canvas.parentElement ?? canvas, "--gb-warning", "#b45309"),
      surface: resolveColor(canvas.parentElement ?? canvas, "--gb-canvas", "#fff"),
    };
    const kindColor: Record<Kind, string> = {
      hard_veto: colors.danger,
      user_rule: colors.warn,
      verified_fact: colors.brand,
      preference: colors.ok,
      owner_card: colors.muted,
    };
    const index = new Map(graph.nodes.map((n) => [n.id, n]));
    const visible = (p: { x: number; y: number }) => p.x > -40 && p.x < size.w + 40 && p.y > -40 && p.y < size.h + 40;
    for (const e of graph.edges) {
      const a = index.get(e.from);
      const b = index.get(e.to);
      if (!a || !b) continue;
      const pa = toScreen(a);
      const pb = toScreen(b);
      if (!visible(pa) && !visible(pb)) continue;
      const lit = hover && (hover.id === a.id || hover.id === b.id);
      ctx.beginPath();
      ctx.setLineDash(e.type === "veto" ? [5, 4] : []);
      ctx.strokeStyle =
        e.type === "veto" ? colors.danger : lit ? colors.brand : e.type === "supersedes" ? colors.muted : colors.border;
      ctx.lineWidth = lit ? 2.5 : 1.2;
      ctx.moveTo(pa.x, pa.y);
      ctx.lineTo(pb.x, pb.y);
      ctx.stroke();
      if (e.type === "supersedes") {
        const ang = Math.atan2(pb.y - pa.y, pb.x - pa.x);
        const tipX = pb.x - Math.cos(ang) * 9;
        const tipY = pb.y - Math.sin(ang) * 9;
        ctx.setLineDash([]);
        ctx.beginPath();
        ctx.moveTo(tipX, tipY);
        ctx.lineTo(tipX - Math.cos(ang - 0.4) * 8, tipY - Math.sin(ang - 0.4) * 8);
        ctx.lineTo(tipX - Math.cos(ang + 0.4) * 8, tipY - Math.sin(ang + 0.4) * 8);
        ctx.closePath();
        ctx.fillStyle = ctx.strokeStyle;
        ctx.fill();
      }
    }
    ctx.setLineDash([]);
    ctx.font = "11px system-ui, sans-serif";
    for (const n of graph.nodes) {
      const p = toScreen(n);
      if (!visible(p)) continue;
      ctx.beginPath();
      ctx.arc(p.x, p.y, hover?.id === n.id ? 9 : 7, 0, Math.PI * 2);
      ctx.fillStyle = n.superseded ? colors.surface : kindColor[n.kind];
      ctx.fill();
      ctx.strokeStyle = kindColor[n.kind];
      ctx.lineWidth = 2;
      ctx.stroke();
      const label = n.label.length > 12 ? `${n.label.slice(0, 12)}…` : n.label;
      const width = ctx.measureText(label).width;
      const lx = p.x + 11 + width > size.w - 4 ? p.x - 11 - width : p.x + 11;
      ctx.fillStyle = n.superseded ? colors.muted : colors.text;
      ctx.fillText(label, lx, p.y + 4);
    }
  }, [graph, hover, size, toScreen]);

  useEffect(() => {
    draw();
  }, [draw]);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      camera.current.scale = Math.min(4, Math.max(0.25, camera.current.scale * (e.deltaY < 0 ? 1.1 : 0.9)));
      draw();
    };
    canvas.addEventListener("wheel", onWheel, { passive: false });
    return () => canvas.removeEventListener("wheel", onWheel);
  }, [draw]);

  const pick = (clientX: number, clientY: number): GraphNode | null => {
    const rect = canvasRef.current?.getBoundingClientRect();
    if (!rect) return null;
    const x = clientX - rect.left;
    const y = clientY - rect.top;
    let best: GraphNode | null = null;
    let bestD = 12;
    for (const n of graph.nodes) {
      const p = toScreen(n);
      const d = Math.hypot(p.x - x, p.y - y);
      if (d < bestD) {
        best = n;
        bestD = d;
      }
    }
    return best;
  };

  const zoom = (factor: number) => {
    camera.current.scale = Math.min(4, Math.max(0.25, camera.current.scale * factor));
    draw();
  };

  if (items.length === 0) return <p className="memory-muted">{t("还没有记忆，关系图为空。")}</p>;
  return (
    <div className="memory-graph">
      <div className="memory-graph-tools">
        <button type="button" className="btn" onClick={() => zoom(1.25)} aria-label={t("放大")}>
          {t("＋")}
        </button>
        <button type="button" className="btn" onClick={() => zoom(0.8)} aria-label={t("缩小")}>
          {t("－")}
        </button>
        <button
          type="button"
          className="btn"
          onClick={() => {
            camera.current = fitCamera(graph.nodes, size.w, size.h);
            draw();
          }}
        >
          {t("复位")}
        </button>
      </div>
      <canvas
        ref={canvasRef}
        role="img"
        aria-label={t("记忆关系图：{nodes} 个条目，{edges} 条关系", {
          nodes: graph.nodes.length,
          edges: graph.edges.length
        })}
        onPointerDown={(e) => {
          drag.current = { x: e.clientX, y: e.clientY };
          e.currentTarget.setPointerCapture(e.pointerId);
        }}
        onPointerMove={(e) => {
          if (drag.current) {
            camera.current.x += (e.clientX - drag.current.x) / camera.current.scale;
            camera.current.y += (e.clientY - drag.current.y) / camera.current.scale;
            drag.current = { x: e.clientX, y: e.clientY };
            draw();
          } else {
            setHover(pick(e.clientX, e.clientY));
          }
        }}
        onPointerUp={() => {
          drag.current = null;
        }}
        onPointerLeave={() => setHover(null)}
      />
      <ul className="memory-graph-kinds" aria-label={t("颜色图例")}>
        {(Object.keys(KIND_LABEL) as Kind[]).map((k) => (
          <li key={k}>
            <span className={`memory-dot memory-dot-${k}`} aria-hidden="true" />
            {t(KIND_LABEL[k])}
          </li>
        ))}
      </ul>
      <p className="memory-muted memory-graph-legend">
        {t("实心圆为当前条目，空心圆为已被替代的旧版本；箭头指向被替代的版本，红色虚线为否决项排除的同主题条目。滚轮缩放，拖动平移。")}
      </p>
      {hover && (
        <p className="memory-graph-hover" aria-live="polite">
          {t(KIND_LABEL[hover.kind])} · {hover.label}
          {hover.superseded ? t("（已被替代）") : ""}
        </p>
      )}
      <ul className="visually-hidden">
        {graph.nodes.map((n) => (
          <li key={n.id}>
            {t("{name}：{text}", { name: t(KIND_LABEL[n.kind]), text: n.label })}
          </li>
        ))}
      </ul>
    </div>
  );
}

function RecallTrace(): React.ReactElement {
  const { t, known } = useText();
  const [query, setQuery] = useState("");
  const [entries, setEntries] = useState<TraceEntry[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const ids = useId();
  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    try {
      const res = await studioStore.api<{ entries: TraceEntry[] }>(
        `/api/memory/recall-trace?q=${encodeURIComponent(query.trim())}`
      );
      setEntries(res.entries);
      setError(null);
    } catch (err) {
      setError(errorText(err));
    }
  };
  return (
    <>
      <p className="memory-muted">{t("输入一句对话，查看哪些记忆会注入、哪些被忽略以及原因。")}</p>
      <form className="hub-bar" onSubmit={(e) => void submit(e)}>
        <label htmlFor={`${ids}-q`} className="visually-hidden">
          {t("模拟的对话内容")}
        </label>
        <input id={`${ids}-q`} className="hub-input" value={query} onChange={(e) => setQuery(e.target.value)} placeholder={t("例如：修一下计费模块")} />
        <button type="submit" className="btn">
          {t("溯源")}
        </button>
      </form>
      {error && <p role="alert" className="memory-error">{error}</p>}
      {entries && entries.length === 0 && <p className="memory-muted">{t("没有任何记忆与之相关。")}</p>}
      {entries && entries.length > 0 && (
        <ul className="hub-list" role="list">
          {entries.map((e, i) => (
            <li key={`${e.item_id}-${i}`} className="hub-item" data-outcome={e.outcome}>
              <div className="hub-item-title">
                <span className={`badge memory-outcome-${e.outcome}`}>
                  {e.outcome === "standing" ? t("常驻") : e.outcome === "recalled" ? t("命中 #{rank}", { rank: e.rank }) : t("忽略")}
                </span>
                <span className="memory-muted">{known(REASON_LABEL[e.reason] ?? e.reason)}</span>
                {externalSourceLabel(e.source_ref) && (
                  <span className="memory-muted">· {externalSourceLabel(e.source_ref)}</span>
                )}
              </div>
              {e.body === null ? (
                <span className="memory-muted">{t("（其他项目的条目，内容不可见）")}</span>
              ) : (
                <span className="memory-body">
                  {fill(t("{name}：{text}"), { name: <strong>{e.entity_key}</strong>, text: e.body })}
                </span>
              )}
            </li>
          ))}
        </ul>
      )}
    </>
  );
}

function OwnerCardEditor({
  card,
  disabled,
  onSave,
}: {
  card: MemoryDetail | undefined;
  disabled: boolean;
  onSave: (body: string) => Promise<void>;
}): React.ReactElement {
  const { t } = useText();
  const [text, setText] = useState(card?.body ?? "");
  const ids = useId();
  useEffect(() => {
    setText(card?.body ?? "");
  }, [card?.body]);
  const lines = text.split("\n").length;
  const over = lines > 10;
  return (
    <>
      <form
        className="field-group"
        onSubmit={(e) => {
          e.preventDefault();
          if (!over && text.trim()) void onSave(text.trim());
        }}
      >
        <label htmlFor={`${ids}-card`}>{t("最多 10 行，写给每个模型看的红线和偏好")}</label>
        <textarea
          id={`${ids}-card`}
          rows={6}
          value={text}
          aria-describedby={`${ids}-count`}
          aria-invalid={over}
          onChange={(e) => setText(e.target.value)}
        />
        <span id={`${ids}-count`} className={over ? "memory-error" : "memory-muted"}>
          {over ? t("{lines} / 10 行，超出后无法保存", { lines }) : t("{lines} / 10 行", { lines })}
        </span>
        <button type="submit" className="btn" disabled={disabled || over || !text.trim()}>
          {t("保存负责人卡")}
        </button>
      </form>
    </>
  );
}

function PortableTransfer({
  disabled,
  onImported,
}: {
  disabled: boolean;
  onImported: () => Promise<void>;
}): React.ReactElement {
  const { t } = useText();
  const [dir, setDir] = useState("");
  const [exported, setExported] = useState<{ dir: string; hash: string } | null>(null);
  const [result, setResult] = useState<ImportResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  const ids = useId();
  const doExport = async () => {
    try {
      const res = await studioStore.api<{ export_dir: string; manifest: { bundle_sha256: string } }>(
        "/api/memory/export",
        { method: "POST" }
      );
      setExported({ dir: res.export_dir, hash: res.manifest.bundle_sha256 });
      setDir(res.export_dir);
      setError(null);
    } catch (err) {
      setError(errorText(err));
    }
  };
  const doImport = async (e: React.FormEvent) => {
    e.preventDefault();
    try {
      const res = await studioStore.api<ImportResult>("/api/memory/import", {
        method: "POST",
        body: JSON.stringify({ bundle_dir: dir.trim() }),
      });
      setResult(res);
      setError(null);
      await onImported();
      await studioStore.refreshMemory("");
    } catch (err) {
      setResult(null);
      setError(errorText(err));
    }
  };
  return (
    <>
      <button type="button" className="btn" onClick={() => void doExport()} disabled={disabled}>
        {t("导出开放包")}
      </button>
      {exported && (
        <pre className="memory-pre">
          {`${t("目录：{dir}", { dir: exported.dir })}\n${t("SHA-256：{hash}", { hash: exported.hash })}`}
        </pre>
      )}
      <form className="field-group" onSubmit={(e) => void doImport(e)}>
        <label htmlFor={`${ids}-dir`}>{t("要导入到当前项目的开放包目录（绝对路径）")}</label>
        <input id={`${ids}-dir`} value={dir} onChange={(e) => setDir(e.target.value)} required />
        <button type="submit" className="btn btn-primary" disabled={disabled || !dir.trim()}>
          {t("校验并导入")}
        </button>
      </form>
      <p className="memory-muted">
        {t("导入前会核对 SHA-256、许可证和密钥。导入的规则和否决项先作为事实保存，需要在列表中逐条确认；方法包只进入待审核状态。")}
      </p>
      {error && <p role="alert" className="memory-error">{t("导入被拒绝：{reason}", { reason: error })}</p>}
      {result && (
        <dl className="kv-list" aria-live="polite">
          <dt>{t("来源项目")}</dt>
          <dd>{result.source_repo_id}</dd>
          <dt>{t("已导入")}</dt>
          <dd>{t("{count} 条", { count: result.imported.length })}</dd>
          <dt>{t("已存在跳过")}</dt>
          <dd>{t("{count} 条", { count: result.skipped.length })}</dd>
          <dt>{t("被拒绝")}</dt>
          <dd>{t("{count} 条", { count: result.rejected.length })}</dd>
          <dt>{t("待你确认")}</dt>
          <dd>{t("{count} 条", { count: result.pending_confirmation.length })}</dd>
          <dt>{t("待审核方法包")}</dt>
          <dd>{result.method_packs_staged.join("、") || t("无")}</dd>
        </dl>
      )}
    </>
  );
}
