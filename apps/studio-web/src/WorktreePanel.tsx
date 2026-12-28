import { useCallback, useEffect, useId, useRef, useState } from "react";
import { describeError, studioStore } from "./store";
import { useText } from "./usePrefs.ts";

interface Lane {
  lane_id: string;
  branch: string;
  path: string;
  planned_paths: string[];
  present: boolean;
  repository_changed: boolean;
  uncommitted: string[];
  commits_ahead: number;
}

interface Preflight {
  preflight: {
    clean: boolean;
    changed_files: string[];
    conflicts: { path: string; line_ranges: [number, number][] }[];
    blocked_by_uncommitted: string[];
  };
  outside_plan: string[];
  source_uncommitted: string[];
}

interface Props {
  active: boolean;
  workspaceId: string;
  revision: number;
  estopEngaged: boolean;
}

function FileList({ label, paths }: { label: string; paths: string[] }) {
  if (paths.length === 0) return null;
  return (
    <div className="diff-hint">
      {label}
      <ul className="diff-plain-list">
        {paths.map((path) => (
          <li key={path}>
            <code>{path}</code>
          </li>
        ))}
      </ul>
    </div>
  );
}

function PreflightResult({ result }: { result: Preflight }) {
  const { t } = useText();
  const { preflight, outside_plan, source_uncommitted } = result;
  if (preflight.changed_files.length === 0) {
    return (
      <div>
        <p className="diff-hint">{t("这个分支还没有可合并的提交。")}</p>
        <FileList label={t("工作树里还没提交的文件：")} paths={source_uncommitted} />
      </div>
    );
  }
  return (
    <div>
      <span className={`badge ${preflight.clean ? "ok" : "danger"}`}>
        {preflight.clean ? t("可以合并，没有冲突") : t("{count} 个文件有冲突", { count: preflight.conflicts.length })}
      </span>
      <FileList
        label={t("冲突位置（行号按合并后的文件计算）：")}
        paths={preflight.conflicts.map((c) =>
          c.line_ranges.length > 0
            ? t("{path}（{ranges} 行）", {
                path: c.path,
                ranges: c.line_ranges.map(([a, b]) => `${a}-${b}`).join(", ")
              })
            : c.path
        )}
      />
      <FileList
        label={t("主工作区里这些文件有未提交的改动，合并前要先处理：")}
        paths={preflight.blocked_by_uncommitted}
      />
      <FileList label={t("改动超出了登记的范围：")} paths={outside_plan} />
      <FileList label={t("工作树里还没提交、不在预检范围内：")} paths={source_uncommitted} />
    </div>
  );
}

export function WorktreePanel({ active, workspaceId, revision, estopEngaged }: Props) {
  const { t, known } = useText();
  const [lanes, setLanes] = useState<Lane[]>([]);
  const [results, setResults] = useState<Record<string, Preflight>>({});
  const [name, setName] = useState("");
  const [paths, setPaths] = useState("");
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState("");
  const loadSeq = useRef(0);
  const fieldId = useId();

  const load = useCallback(async () => {
    const seq = ++loadSeq.current;
    try {
      const res = await studioStore.api<{ lanes: Lane[] }>("/api/git/worktrees");
      if (seq === loadSeq.current) setLanes(res.lanes);
    } catch (err) {
      if (seq === loadSeq.current) setMessage(t("读取工作树失败：{reason}", { reason: known(describeError(err)) }));
    }
  }, [t, known]);

  useEffect(() => {
    loadSeq.current += 1;
    setLanes([]);
    setResults({});
    setMessage("");
  }, [workspaceId]);

  useEffect(() => {
    if (active && workspaceId) void load();
  }, [active, workspaceId, revision, load]);

  const run = async (action: () => Promise<string>) => {
    setBusy(true);
    setMessage("");
    try {
      setMessage(await action());
    } catch (err) {
      setMessage(known(describeError(err)));
    } finally {
      setBusy(false);
      await load();
    }
  };

  const waiting = () => setMessage(t("等待你允许本次操作。"));

  const create = (e: React.FormEvent) => {
    e.preventDefault();
    void run(async () => {
      const res = await studioStore.gatedPost<{
        receipt: { elapsed_ms: number; skipped_uncommitted: string[] };
      }>(
        "/api/git/worktrees",
        {
          lane_id: name.trim(),
          planned_paths: paths
            .split(/[,，\n]/)
            .map((p) => p.trim())
            .filter(Boolean)
        },
        waiting
      );
      setName("");
      setPaths("");
      const skipped = res.receipt.skipped_uncommitted;
      const took = t("已新建，用时 {seconds} 秒。", { seconds: (res.receipt.elapsed_ms / 1000).toFixed(1) });
      return skipped.length > 0
        ? `${took} ${t("以下未提交的改动没有带过去：{files}", { files: skipped.join(", ") })}`
        : took;
    });
  };

  return (
    <section className="inspector-card" aria-label={t("并行工作树")}>
      <h2 className="section-heading">{t("并行工作树")}</h2>
      <p className="diff-hint">
        {t("从当前提交复制一份独立目录，让多个任务同时改代码。改动范围重叠的会被拦下。")}
      </p>
      <form className="field-group" onSubmit={create}>
        <label htmlFor={`${fieldId}-name`}>{t("名称（小写字母、数字、连字符）")}</label>
        <input
          id={`${fieldId}-name`}
          required
          pattern="[a-z0-9][a-z0-9\-]{0,39}"
          autoComplete="off"
          spellCheck={false}
          value={name}
          onChange={(e) => setName(e.target.value)}
        />
        <label htmlFor={`${fieldId}-paths`}>{t("计划改动的文件或目录（逗号分隔）")}</label>
        <input
          id={`${fieldId}-paths`}
          required
          autoComplete="off"
          spellCheck={false}
          placeholder={t("例如：src/login, docs/login.md")}
          value={paths}
          onChange={(e) => setPaths(e.target.value)}
        />
        <button type="submit" className="btn" disabled={busy || estopEngaged || !workspaceId}>
          {t("新建工作树")}
        </button>
      </form>
      {message && (
        <p className="diff-hint" role="status">
          {message}
        </p>
      )}
      {lanes.length > 0 && (
        <ul className="memory-list" role="list">
          {lanes.map((lane) => (
            <li key={lane.lane_id} className="memory-item">
              <div className="memory-item-head">
                <strong>{lane.lane_id}</strong>
                <span className={`badge ${lane.uncommitted.length > 0 || lane.repository_changed ? "warn" : "ok"}`}>
                  {!lane.present
                    ? t("目录已丢失")
                    : lane.repository_changed
                      ? t("仓库指向变了，没有读取")
                      : lane.uncommitted.length > 0
                        ? t("{count} 个文件未提交", { count: lane.uncommitted.length })
                        : t("{count} 个新提交", { count: lane.commits_ahead })}
                </span>
              </div>
              <span className="diff-hint">{t("范围：{paths}", { paths: lane.planned_paths.join(", ") })}</span>
              <code className="lane-path">{lane.path}</code>
              <div className="diff-actions">
                <button
                  type="button"
                  className="btn-mini"
                  disabled={busy}
                  onClick={() =>
                    void run(async () => {
                      const res = await studioStore.api<Preflight>("/api/git/preflight-merge", {
                        method: "POST",
                        body: JSON.stringify({ source: lane.branch })
                      });
                      setResults((prev) => ({ ...prev, [lane.lane_id]: res }));
                      return "";
                    })
                  }
                >
                  {t("合并预检")}
                </button>
                <button
                  type="button"
                  className="btn-mini"
                  disabled={busy || !lane.present}
                  onClick={() =>
                    void run(async () => {
                      await studioStore.registerWorkspace(lane.path, lane.lane_id);
                      return t("已登记，可在项目列表里切换到 {name}。", { name: lane.lane_id });
                    })
                  }
                >
                  {t("登记为项目")}
                </button>
                <button
                  type="button"
                  className="btn-mini"
                  disabled={busy || estopEngaged}
                  onClick={() =>
                    void run(async () => {
                      await studioStore.gatedPost(
                        "/api/git/worktrees/remove",
                        { lane_id: lane.lane_id },
                        waiting
                      );
                      return t("已回收 {name}，分支 {branch} 保留。", { name: lane.lane_id, branch: lane.branch });
                    })
                  }
                >
                  {t("回收")}
                </button>
              </div>
              {results[lane.lane_id] && <PreflightResult result={results[lane.lane_id]} />}
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
