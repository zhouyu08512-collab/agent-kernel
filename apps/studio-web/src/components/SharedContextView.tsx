import { useEffect, useState } from "react";
import {
  Check,
  Download,
  ExternalLink,
  Plus,
  RotateCcw,
  Search,
  ShieldAlert,
  Sparkles,
  Trash2,
} from "lucide-react";
import type {
  AssignmentRecord,
  MemoryEntry,
  MemoryJournalRecord,
  SkillRecord,
  StudioContextSummary,
  TopicHit,
  WorkspaceFilesPayload,
} from "../lib/api";
import { studioApi } from "../lib/api";
import type { Lang } from "../lib/i18n";
import { t } from "../lib/i18n";
import { MarkdownView } from "./MarkdownView";
import type { SharedContextPillar } from "./Sidebar";

interface SharedContextViewProps {
  lang: Lang;
  pillar: SharedContextPillar;
  summary: StudioContextSummary | null;
  wsFiles: WorkspaceFilesPayload | null;
  onOpenPreviewFile: (relPath: string) => void;
  onRefreshAll: () => void;
}

export function SharedContextView({
  lang,
  pillar,
  summary,
  wsFiles,
  onOpenPreviewFile,
  onRefreshAll,
}: SharedContextViewProps) {
  const [selectedDoc, setSelectedDoc] = useState<string>("");
  const [docContent, setDocContent] = useState<string>("");
  const [assignments, setAssignments] = useState<AssignmentRecord[]>([]);
  const [skills, setSkills] = useState<SkillRecord[]>([]);
  const [skillImportMd, setSkillImportMd] = useState("");
  const [skillImportLabel, setSkillImportLabel] = useState("custom-skill");
  const [exportedPkg, setExportedPkg] = useState<string | null>(null);
  const [memQuery, setMemQuery] = useState("");
  const [memories, setMemories] = useState<MemoryEntry[]>([]);
  const [topicHits, setTopicHits] = useState<TopicHit[]>([]);
  const [journal, setJournal] = useState<MemoryJournalRecord[]>([]);
  const [newMemText, setNewMemText] = useState("");
  const [newMemUntil, setNewMemUntil] = useState("");
  const [newTaskTitle, setNewTaskTitle] = useState("");
  const [newTaskAssignee, setNewTaskAssignee] = useState("engineer");
  const [statusMsg, setStatusMsg] = useState<string | null>(null);

  const notify = (msg: string) => {
    setStatusMsg(msg);
    setTimeout(() => setStatusMsg(null), 2600);
  };

  useEffect(() => {
    if (pillar === "plans" || pillar === "docs" || pillar === "designs") {
      const folder =
        pillar === "plans"
          ? summary?.plans ?? []
          : pillar === "docs"
            ? summary?.docs ?? []
            : summary?.designs ?? [];
      const prefix = `.studio/${pillar}`;
      if (folder.length > 0 && !selectedDoc.startsWith(prefix)) {
        const first = `${prefix}/${folder[0]}`;
        setSelectedDoc(first);
      } else if (folder.length === 0) {
        setSelectedDoc("");
        setDocContent("");
      }
    } else if (pillar === "tasks") {
      void studioApi
        .getAssignments()
        .then((res) => setAssignments(res.assignments))
        .catch(() => {});
    } else if (pillar === "skills") {
      void studioApi
        .getSkills()
        .then((res) => setSkills(res.skills))
        .catch(() => {});
    } else if (pillar === "memories") {
      void studioApi
        .getMemories(memQuery)
        .then((res) => {
          setMemories(res.recall.live_entries);
          setTopicHits(res.recall.matched_topics);
          setJournal(res.journal);
        })
        .catch(() => {});
    }
  }, [pillar, summary, memQuery, selectedDoc]);

  useEffect(() => {
    if (!selectedDoc) return;
    void studioApi
      .readFile(selectedDoc)
      .then((res) => setDocContent(res.content))
      .catch(() => setDocContent(""));
  }, [selectedDoc]);

  return (
    <div className="flex h-full min-h-0 flex-1 flex-col bg-app">
      <header className="flex h-12 shrink-0 items-center justify-between border-b border-edge px-4">
        <div className="text-[15px] font-semibold text-ink">
          {t(lang, pillar)}
        </div>
        {statusMsg && (
          <span className="text-[12px] text-accent-text">{statusMsg}</span>
        )}
      </header>

      <div className="flex-1 overflow-y-auto p-4">
        {(pillar === "plans" || pillar === "docs" || pillar === "designs") && (
          <div className="space-y-4">
            <div className="flex flex-wrap gap-2">
              {(pillar === "plans"
                ? summary?.plans ?? []
                : pillar === "docs"
                  ? summary?.docs ?? []
                  : summary?.designs ?? []
              ).map((fname) => {
                const rel = `.studio/${pillar}/${fname}`;
                const active = selectedDoc === rel;
                return (
                  <button
                    key={rel}
                    type="button"
                    onClick={() => setSelectedDoc(rel)}
                    className={`cursor-pointer rounded-lg border px-3 py-1.5 font-mono text-[12px] ${
                      active
                        ? "border-accent bg-raised text-ink font-medium"
                        : "border-hairline bg-card text-ink-secondary hover:bg-raised-hover"
                    }`}
                  >
                    {fname}
                  </button>
                );
              })}
            </div>

            {pillar === "designs" &&
              (wsFiles?.preview_html_files?.length || wsFiles?.upload_files?.length) && (
                <div className="rounded-xl border border-hairline bg-card p-3">
                  <div className="mb-2 text-[12.5px] font-medium text-ink-secondary">
                    Live HTML & Reference Assets
                  </div>
                  <div className="flex flex-wrap gap-2">
                    {[
                      ...(wsFiles?.preview_html_files ?? []),
                      ...(wsFiles?.upload_files ?? []),
                    ].map((file) => (
                      <button
                        key={file}
                        type="button"
                        onClick={() => onOpenPreviewFile(file)}
                        className="inline-flex cursor-pointer items-center gap-1 rounded-lg border border-hairline bg-control px-2.5 py-1 font-mono text-[11.5px] text-accent-text hover:bg-raised-hover"
                      >
                        <ExternalLink className="h-3 w-3" />
                        <span>{file}</span>
                      </button>
                    ))}
                  </div>
                </div>
              )}

            {docContent ? (
              <div className="rounded-2xl border border-hairline bg-card p-5">
                <div className="mb-3 border-b border-edge pb-2 font-mono text-[11.5px] text-ink-tertiary">
                  {selectedDoc}
                </div>
                <MarkdownView content={docContent} />
              </div>
            ) : (
              <div className="rounded-xl border border-hairline bg-card p-4 text-[13px] text-ink-tertiary">
                No files in <code>.studio/{pillar}/</code> yet.
              </div>
            )}
          </div>
        )}

        {pillar === "tasks" && (
          <div className="space-y-4">
            <form
              onSubmit={async (e) => {
                e.preventDefault();
                if (!newTaskTitle.trim()) return;
                await studioApi.createAssignment({
                  assignee_bot_id: newTaskAssignee,
                  title: newTaskTitle.trim(),
                  brief: newTaskTitle.trim(),
                });
                setNewTaskTitle("");
                const res = await studioApi.getAssignments();
                setAssignments(res.assignments);
                onRefreshAll();
              }}
              className="flex flex-wrap gap-2 rounded-xl border border-hairline bg-card p-3"
            >
              <input
                value={newTaskTitle}
                onChange={(e) => setNewTaskTitle(e.target.value)}
                placeholder="New Assignment title..."
                className="min-w-[200px] flex-1 rounded-lg border border-hairline bg-inset px-3 py-1.5 text-[13px]"
              />
              <select
                value={newTaskAssignee}
                onChange={(e) => setNewTaskAssignee(e.target.value)}
                className="rounded-lg border border-hairline bg-inset px-2.5 py-1.5 text-[12.5px]"
              >
                <option value="researcher">researcher</option>
                <option value="architect">architect</option>
                <option value="designer">designer</option>
                <option value="engineer">engineer</option>
                <option value="critic">critic</option>
              </select>
              <button
                type="submit"
                className="inline-flex cursor-pointer items-center gap-1 rounded-lg bg-accent px-3 py-1.5 text-[12.5px] font-medium text-white"
              >
                <Plus className="h-3.5 w-3.5" />
                <span>Add</span>
              </button>
            </form>

            <div className="space-y-2">
              {assignments.length === 0 ? (
                <div className="rounded-xl border border-hairline bg-card p-4 text-[13px] text-ink-tertiary">
                  No active Assignments in SQLite runtime yet.
                </div>
              ) : (
                assignments.map((a) => (
                  <div
                    key={a.id}
                    className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-hairline bg-card p-3"
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-2">
                        <span className="font-mono text-[11px] text-ink-tertiary">
                          {a.id}
                        </span>
                        <span className="rounded-full bg-control px-2 py-0.5 font-mono text-[11px] text-ink">
                          {a.status}
                        </span>
                        <span className="rounded-full bg-inset px-2 py-0.5 font-mono text-[11px] text-ink-secondary">
                          @{a.assignee_bot_id} · d={a.depth}
                        </span>
                      </div>
                      <div className="mt-1 text-[13.5px] font-medium text-ink">
                        {a.title}
                      </div>
                    </div>
                    {a.status !== "completed" &&
                      a.status !== "failed" &&
                      a.status !== "cancelled" && (
                        <div className="flex gap-1.5">
                          <button
                            type="button"
                            onClick={async () => {
                              await studioApi.transitionAssignment({
                                id: a.id,
                                action: "transition",
                                status: "completed",
                                detail: "Completed from Studio board",
                              });
                              const res = await studioApi.getAssignments();
                              setAssignments(res.assignments);
                            }}
                            className="cursor-pointer rounded-lg border border-success/40 bg-success/15 px-2.5 py-1 text-[11.5px] text-ink"
                          >
                            Complete
                          </button>
                        </div>
                      )}
                  </div>
                ))
              )}
            </div>
          </div>
        )}

        {pillar === "skills" && (
          <div className="space-y-4">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="inline-flex items-center gap-1.5 text-[12.5px] text-ink-secondary">
                <ShieldAlert className="h-4 w-4 text-warning" />
                <span>Imports land staged/disabled until explicitly approved.</span>
              </div>
              <button
                type="button"
                onClick={async () => {
                  const md = await studioApi.exportSanitizedTeam();
                  setExportedPkg(md);
                }}
                className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg border border-hairline bg-card px-3 py-1.5 text-[12px] font-medium text-ink hover:bg-raised-hover"
              >
                <Download className="h-3.5 w-3.5" />
                <span>{t(lang, "exportTeam")}</span>
              </button>
            </div>

            <div className="space-y-2">
              {skills.map((s) => (
                <div
                  key={s.slug}
                  className="rounded-xl border border-hairline bg-card p-3.5"
                >
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div>
                      <div className="flex items-center gap-2">
                        <span className="font-mono text-[11px] text-ink-tertiary">
                          {s.id}
                        </span>
                        <span className="text-[14px] font-semibold text-ink">
                          {s.title}
                        </span>
                        <span
                          className={`rounded-full px-2 py-0.5 font-mono text-[11px] ${
                            s.status === "active"
                              ? "bg-success/15 text-success"
                              : s.status === "staged"
                                ? "bg-warning/15 text-warning"
                                : "bg-control text-ink-tertiary"
                          }`}
                        >
                          {s.status}
                        </span>
                      </div>
                      <div className="mt-1 font-mono text-[11.5px] text-ink-tertiary">
                        applies_to: [{s.applies_to.join(", ")}] · {s.rel_path}
                      </div>
                    </div>

                    <div className="flex gap-1.5">
                      {s.status !== "active" && (
                        <button
                          type="button"
                          onClick={async () => {
                            await studioApi.setSkillStatus(s.slug, "active");
                            const res = await studioApi.getSkills();
                            setSkills(res.skills);
                            onRefreshAll();
                          }}
                          className="inline-flex cursor-pointer items-center gap-1 rounded-lg border border-success/50 bg-success/15 px-2.5 py-1 text-[11.5px] font-medium text-ink"
                        >
                          <Check className="h-3.5 w-3.5" />
                          <span>{t(lang, "approve")}</span>
                        </button>
                      )}
                      {s.status === "active" && (
                        <button
                          type="button"
                          onClick={async () => {
                            await studioApi.setSkillStatus(s.slug, "disabled");
                            const res = await studioApi.getSkills();
                            setSkills(res.skills);
                            onRefreshAll();
                          }}
                          className="cursor-pointer rounded-lg border border-hairline bg-control px-2.5 py-1 text-[11.5px] text-ink-secondary"
                        >
                          {t(lang, "disable")}
                        </button>
                      )}
                      {s.status === "staged" && (
                        <button
                          type="button"
                          onClick={async () => {
                            await studioApi.setSkillStatus(s.slug, "deny");
                            const res = await studioApi.getSkills();
                            setSkills(res.skills);
                            onRefreshAll();
                          }}
                          className="inline-flex cursor-pointer items-center gap-1 rounded-lg border border-danger/40 bg-danger/10 px-2.5 py-1 text-[11.5px] text-danger"
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                          <span>{t(lang, "deny")}</span>
                        </button>
                      )}
                    </div>
                  </div>
                </div>
              ))}
            </div>

            <form
              onSubmit={async (e) => {
                e.preventDefault();
                if (!skillImportMd.trim()) return;
                await studioApi.importSkill(skillImportMd, skillImportLabel);
                setSkillImportMd("");
                const res = await studioApi.getSkills();
                setSkills(res.skills);
                notify("Imported as staged (pending approval)");
                onRefreshAll();
              }}
              className="space-y-2 rounded-xl border border-hairline bg-card p-3.5"
            >
              <div className="text-[12.5px] font-medium text-ink">
                {t(lang, "importSkill")}
              </div>
              <input
                value={skillImportLabel}
                onChange={(e) => setSkillImportLabel(e.target.value)}
                placeholder="skill slug..."
                className="w-full rounded-lg border border-hairline bg-inset px-3 py-1.5 font-mono text-[12px]"
              />
              <textarea
                value={skillImportMd}
                onChange={(e) => setSkillImportMd(e.target.value)}
                rows={4}
                placeholder="Paste .md skill content..."
                className="w-full rounded-lg border border-hairline bg-inset p-2.5 font-mono text-[12px]"
              />
              <button
                type="submit"
                className="cursor-pointer rounded-lg bg-accent px-3 py-1.5 text-[12px] font-medium text-white"
              >
                {t(lang, "importSkill")}
              </button>
            </form>

            {exportedPkg && (
              <div className="rounded-xl border border-hairline bg-card p-3.5">
                <div className="mb-2 flex items-center justify-between text-[12.5px] font-medium">
                  <span>Sanitized Team Package (Zero Credentials / Zero Memories)</span>
                  <button
                    type="button"
                    onClick={() => setExportedPkg(null)}
                    className="cursor-pointer text-ink-tertiary hover:text-ink"
                  >
                    Close
                  </button>
                </div>
                <pre className="max-h-72 overflow-auto rounded-lg bg-inset p-3 font-mono text-[11.5px]">
                  {exportedPkg}
                </pre>
              </div>
            )}
          </div>
        )}

        {pillar === "memories" && (
          <div className="space-y-4">
            <div className="flex flex-wrap gap-2">
              <div className="flex min-w-[200px] flex-1 items-center gap-2 rounded-lg border border-hairline bg-card px-3 py-1.5">
                <Search className="h-4 w-4 text-ink-tertiary" />
                <input
                  value={memQuery}
                  onChange={(e) => setMemQuery(e.target.value)}
                  placeholder="Recall memories & topics..."
                  className="w-full bg-transparent text-[13px] focus:outline-none"
                />
              </div>
              <button
                type="button"
                onClick={async () => {
                  const res = await studioApi.tidyMemories();
                  notify(`Archived ${res.archived} expired entries`);
                  const m = await studioApi.getMemories(memQuery);
                  setMemories(m.recall.live_entries);
                  setJournal(m.journal);
                  onRefreshAll();
                }}
                className="inline-flex cursor-pointer items-center gap-1 rounded-lg border border-hairline bg-card px-3 py-1.5 text-[12px] text-ink-secondary hover:bg-raised-hover"
              >
                <Sparkles className="h-3.5 w-3.5" />
                <span>{t(lang, "tidyMemory")}</span>
              </button>
            </div>

            <form
              onSubmit={async (e) => {
                e.preventDefault();
                if (!newMemText.trim()) return;
                await studioApi.appendMemory(
                  newMemText.trim(),
                  newMemUntil.trim() || undefined,
                );
                setNewMemText("");
                setNewMemUntil("");
                const m = await studioApi.getMemories(memQuery);
                setMemories(m.recall.live_entries);
                setJournal(m.journal);
                notify("Memory saved (secrets redacted)");
                onRefreshAll();
              }}
              className="flex flex-wrap gap-2 rounded-xl border border-hairline bg-card p-3"
            >
              <input
                value={newMemText}
                onChange={(e) => setNewMemText(e.target.value)}
                placeholder="Add shared project memory (keys auto-redacted)..."
                className="min-w-[220px] flex-1 rounded-lg border border-hairline bg-inset px-3 py-1.5 text-[13px]"
              />
              <input
                value={newMemUntil}
                onChange={(e) => setNewMemUntil(e.target.value)}
                placeholder="until YYYY-MM-DD"
                className="w-36 rounded-lg border border-hairline bg-inset px-2.5 py-1.5 font-mono text-[12px]"
              />
              <button
                type="submit"
                className="cursor-pointer rounded-lg bg-accent px-3 py-1.5 text-[12px] font-medium text-white"
              >
                {t(lang, "appendMemory")}
              </button>
            </form>

            {topicHits.length > 0 && (
              <div className="space-y-2">
                <div className="text-[12px] font-medium text-ink-tertiary">
                  Matched Topic Notes
                </div>
                {topicHits.map((hit) => (
                  <div
                    key={hit.slug}
                    className="rounded-xl border border-hairline bg-card p-3"
                  >
                    <div className="font-semibold text-ink">
                      {hit.title}{" "}
                      <span className="font-mono text-[11px] text-accent-text">
                        (score={hit.score})
                      </span>
                    </div>
                    <pre className="mt-1 whitespace-pre-wrap font-sans text-[12.5px] text-ink-secondary">
                      {hit.snippet}
                    </pre>
                  </div>
                ))}
              </div>
            )}

            <div className="space-y-1.5">
              <div className="text-[12px] font-medium text-ink-tertiary">
                Active Core Entries ({memories.length})
              </div>
              {memories.map((m, i) => (
                <div
                  key={`${m.id ?? i}-${m.text.slice(0, 12)}`}
                  className="rounded-xl border border-hairline bg-card px-3.5 py-2.5 text-[13px]"
                >
                  <div className="flex items-center gap-2 font-mono text-[11px] text-ink-tertiary">
                    {m.id && <span>{m.id}</span>}
                    <span>{m.date}</span>
                    <span>from {m.source}</span>
                    {m.until && (
                      <span className="rounded bg-warning/15 px-1.5 py-0.5 text-warning">
                        until {m.until}
                      </span>
                    )}
                  </div>
                  <div className="mt-1 text-ink">{m.text}</div>
                </div>
              ))}
            </div>

            {journal.length > 0 && (
              <div className="space-y-1.5">
                <div className="text-[12px] font-medium text-ink-tertiary">
                  Memory Journal (1-Click Undo)
                </div>
                {journal
                  .slice()
                  .reverse()
                  .slice(0, 10)
                  .map((j) => (
                    <div
                      key={j.entry_id}
                      className="flex items-center justify-between gap-2 rounded-xl border border-hairline bg-card px-3 py-2 text-[12px]"
                    >
                      <div className="min-w-0 flex-1">
                        <span className="font-mono text-ink-tertiary">
                          {j.entry_id} · {j.action}
                        </span>
                        <div className="truncate text-ink">{j.summary}</div>
                      </div>
                      {!j.undone && j.action !== "undo" && (
                        <button
                          type="button"
                          onClick={async () => {
                            await studioApi.undoMemory(j.entry_id);
                            const m = await studioApi.getMemories(memQuery);
                            setMemories(m.recall.live_entries);
                            setJournal(m.journal);
                            onRefreshAll();
                          }}
                          className="inline-flex cursor-pointer items-center gap-1 rounded-lg border border-hairline bg-control px-2.5 py-1 text-[11px] text-ink hover:bg-raised-hover"
                        >
                          <RotateCcw className="h-3 w-3" />
                          <span>Undo</span>
                        </button>
                      )}
                    </div>
                  ))}
              </div>
            )}
          </div>
        )}
      </div>
    </div>
  );
}
