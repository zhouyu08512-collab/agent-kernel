import React, { useEffect, useId, useRef, useState } from "react";
import { X } from "lucide-react";
import type { RoleBot } from "../lib/api";
import { studioApi } from "../lib/api";
import type { Lang } from "../lib/i18n";
import { t } from "../lib/i18n";
import { BotAvatar, TeamRoomAvatar } from "./BotAvatar";
import type { NavTarget } from "./Sidebar";

/** Native modal <dialog> compliant with modern-web-guidance `dialog` + light-dismiss backdrop click. */
function ModalShell({
  open,
  title,
  onClose,
  children,
}: {
  open: boolean;
  title: string;
  onClose: () => void;
  children: React.ReactNode;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  const titleId = useId();

  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    if (open && !el.open) {
      el.returnValue = "";
      el.showModal();
    } else if (!open && el.open) {
      el.close();
    }
  }, [open]);

  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const handleClose = () => {
      el.returnValue = "";
      onClose();
    };
    el.addEventListener("close", handleClose);
    return () => el.removeEventListener("close", handleClose);
  }, [onClose]);

  return (
    <dialog
      ref={ref}
      aria-labelledby={titleId}
      {...({ closedby: "any" } as Record<string, string>)}
      onClick={(e) => {
        if (e.target === ref.current) {
          ref.current?.close();
        }
      }}
    >
      <div className="p-5">
        <div className="mb-4 flex items-center justify-between">
          <h1 id={titleId} className="m-0 text-[18px] font-semibold text-ink">
            {title}
          </h1>
          <button
            type="button"
            aria-label="Close"
            onClick={() => ref.current?.close()}
            className="flex h-7 w-7 cursor-pointer items-center justify-center rounded-lg text-ink-secondary hover:bg-raised hover:text-ink"
          >
            <X className="h-4 w-4" />
          </button>
        </div>
        {children}
      </div>
    </dialog>
  );
}

export function AddRepoDialog({
  open,
  lang,
  onClose,
  onSwitchRepo,
}: {
  open: boolean;
  lang: Lang;
  onClose: () => void;
  onSwitchRepo: (path: string) => Promise<void>;
}) {
  const [repoPath, setRepoPath] = useState("");
  return (
    <ModalShell open={open} title={t(lang, "openFolder")} onClose={onClose}>
      <form
        method="dialog"
        onSubmit={async (e) => {
          e.preventDefault();
          if (repoPath.trim()) {
            await onSwitchRepo(repoPath.trim());
            setRepoPath("");
            onClose();
          }
        }}
        className="space-y-4"
      >
        <input
          value={repoPath}
          onChange={(e) => setRepoPath(e.target.value)}
          placeholder="/Users/zhou/Documents/..."
          autoFocus
          className="w-full rounded-lg border border-hairline bg-inset px-3 py-2 font-mono text-[13px] text-ink"
        />
        <div className="flex justify-end gap-2">
          <button
            type="button"
            onClick={onClose}
            className="cursor-pointer rounded-full border border-hairline bg-control px-3.5 py-1.5 text-[13px]"
          >
            {t(lang, "cancel")}
          </button>
          <button
            type="submit"
            className="cursor-pointer rounded-full bg-ink px-4 py-1.5 text-[13px] font-medium text-app"
          >
            {t(lang, "save")}
          </button>
        </div>
      </form>
    </ModalShell>
  );
}

export function BotEditorDialog({
  open,
  lang,
  editingBot,
  onClose,
  onSaved,
}: {
  open: boolean;
  lang: Lang;
  editingBot: RoleBot | null;
  onClose: () => void;
  onSaved: () => Promise<void>;
}) {
  const [name, setName] = useState("");
  const [avatar, setAvatar] = useState("🤖");
  const [tagline, setTagline] = useState("");
  const [personaPrompt, setPersonaPrompt] = useState("");
  const [subtaskKind, setSubtaskKind] = useState("implement");
  const [preferredSlot, setPreferredSlot] = useState("auto");
  const [model, setModel] = useState("");
  const [effort, setEffort] = useState("");
  const [canDelegate, setCanDelegate] = useState(true);

  useEffect(() => {
    if (editingBot) {
      setName(editingBot.name);
      setAvatar(editingBot.avatar);
      setTagline(editingBot.tagline);
      setPersonaPrompt(editingBot.persona_prompt);
      setSubtaskKind(editingBot.subtask_kind);
      setPreferredSlot(editingBot.preferred_slot ?? "auto");
      setModel(editingBot.model ?? "");
      setEffort(editingBot.reasoning_effort ?? "");
      setCanDelegate(editingBot.can_delegate);
    } else {
      setName("");
      setAvatar("🤖");
      setTagline("");
      setPersonaPrompt("");
      setSubtaskKind("implement");
      setPreferredSlot("auto");
      setModel("");
      setEffort("");
      setCanDelegate(true);
    }
  }, [editingBot, open]);

  return (
    <ModalShell
      open={open}
      title={editingBot ? `Edit ${editingBot.name}` : t(lang, "newBot")}
      onClose={onClose}
    >
      <form
        method="dialog"
        onSubmit={async (e) => {
          e.preventDefault();
          const slug =
            editingBot?.id ??
            (name
              .trim()
              .toLowerCase()
              .replace(/[^a-z0-9]+/g, "-")
              .replace(/^-|-$/g, "") || `bot-${Date.now()}`);
          await studioApi.saveBot({
            id: slug,
            name: name.trim() || slug,
            avatar: avatar.trim() || "🤖",
            tagline: tagline.trim() || "Custom coordinator",
            persona_prompt: personaPrompt.trim(),
            subtask_kind: subtaskKind,
            preferred_slot: preferredSlot,
            model: model.trim() || null,
            reasoning_effort: effort.trim() || null,
            avoid_same_vendor_as: editingBot?.avoid_same_vendor_as ?? null,
            can_delegate: canDelegate,
            built_in: editingBot?.built_in ?? false,
          });
          await onSaved();
          onClose();
        }}
        className="space-y-3"
      >
        <div className="grid grid-cols-4 gap-2">
          <div className="col-span-3">
            <label className="mb-1 block text-[12px] text-ink-secondary">Name</label>
            <input
              value={name}
              onChange={(e) => setName(e.target.value)}
              autoFocus
              className="w-full rounded-lg border border-hairline bg-inset px-3 py-1.5 text-[13px]"
            />
          </div>
          <div>
            <label className="mb-1 block text-[12px] text-ink-secondary">Avatar</label>
            <input
              value={avatar}
              onChange={(e) => setAvatar(e.target.value)}
              className="w-full rounded-lg border border-hairline bg-inset px-3 py-1.5 text-[13px]"
            />
          </div>
        </div>
        <div>
          <label className="mb-1 block text-[12px] text-ink-secondary">Tagline</label>
          <input
            value={tagline}
            onChange={(e) => setTagline(e.target.value)}
            className="w-full rounded-lg border border-hairline bg-inset px-3 py-1.5 text-[13px]"
          />
        </div>
        <div className="grid grid-cols-3 gap-2">
          <div>
            <label className="mb-1 block text-[12px] text-ink-secondary">Role Kind</label>
            <select
              value={subtaskKind}
              onChange={(e) => setSubtaskKind(e.target.value)}
              className="w-full rounded-lg border border-hairline bg-inset px-2 py-1.5 text-[12.5px]"
            >
              <option value="investigate">investigate</option>
              <option value="verifier_design">verifier_design</option>
              <option value="implement">implement</option>
              <option value="semantic_review">semantic_review</option>
            </select>
          </div>
          <div>
            <label className="mb-1 block text-[12px] text-ink-secondary">Slot</label>
            <select
              value={preferredSlot}
              onChange={(e) => setPreferredSlot(e.target.value)}
              className="w-full rounded-lg border border-hairline bg-inset px-2 py-1.5 text-[12.5px]"
            >
              <option value="auto">auto</option>
              <option value="codex-local">codex-local</option>
              <option value="antigravity-local">antigravity-local</option>
              <option value="gemini-cloud">gemini-cloud</option>
            </select>
          </div>
          <div>
            <label className="mb-1 block text-[12px] text-ink-secondary">Model</label>
            <input
              value={model}
              onChange={(e) => setModel(e.target.value)}
              placeholder="default"
              className="w-full rounded-lg border border-hairline bg-inset px-2.5 py-1.5 text-[12.5px]"
            />
          </div>
        </div>
        <label className="flex items-center gap-2 text-[12.5px] text-ink">
          <input
            type="checkbox"
            checked={canDelegate}
            onChange={(e) => setCanDelegate(e.target.checked)}
          />
          <span>Allow Coordinator sub-delegation (can_delegate)</span>
        </label>
        <div>
          <label className="mb-1 block text-[12px] text-ink-secondary">
            System Persona Prompt
          </label>
          <textarea
            value={personaPrompt}
            onChange={(e) => setPersonaPrompt(e.target.value)}
            rows={4}
            className="w-full rounded-lg border border-hairline bg-inset p-2.5 text-[12.5px]"
          />
        </div>
        <div className="flex items-center justify-between pt-1">
          {editingBot && !editingBot.built_in ? (
            <button
              type="button"
              onClick={async () => {
                await studioApi.deleteBot(editingBot.id);
                await onSaved();
                onClose();
              }}
              className="cursor-pointer rounded-full border border-danger/40 bg-danger/10 px-3.5 py-1.5 text-[12.5px] text-danger"
            >
              {t(lang, "delete")}
            </button>
          ) : (
            <span />
          )}
          <div className="flex gap-2">
            <button
              type="button"
              onClick={onClose}
              className="cursor-pointer rounded-full border border-hairline bg-control px-3.5 py-1.5 text-[12.5px]"
            >
              {t(lang, "cancel")}
            </button>
            <button
              type="submit"
              className="cursor-pointer rounded-full bg-ink px-4 py-1.5 text-[12.5px] font-medium text-app"
            >
              {t(lang, "save")}
            </button>
          </div>
        </div>
      </form>
    </ModalShell>
  );
}

export function CommandPaletteDialog({
  open,
  lang,
  bots,
  onClose,
  onSelectNav,
  onOpenSettings,
}: {
  open: boolean;
  lang: Lang;
  bots: RoleBot[];
  onClose: () => void;
  onSelectNav: (nav: NavTarget) => void;
  onOpenSettings: () => void;
}) {
  const [q, setQ] = useState("");
  const actions: Array<{ label: string; icon?: React.ReactNode; run: () => void }> = [
    {
      label: "# Team Room",
      icon: <TeamRoomAvatar size="xs" />,
      run: () => onSelectNav({ kind: "chat", threadId: "team" }),
    },
    ...bots.map((b) => ({
      label: `${b.name} (@${b.id})`,
      icon: <BotAvatar botId={b.id} avatar={b.avatar} size="xs" />,
      run: () => onSelectNav({ kind: "chat", threadId: `bot-${b.id}`, botId: b.id }),
    })),
    { label: "Plans", run: () => onSelectNav({ kind: "context", pillar: "plans" }) },
    { label: "Docs", run: () => onSelectNav({ kind: "context", pillar: "docs" }) },
    { label: "Designs", run: () => onSelectNav({ kind: "context", pillar: "designs" }) },
    { label: "Tasks", run: () => onSelectNav({ kind: "context", pillar: "tasks" }) },
    { label: "Skills", run: () => onSelectNav({ kind: "context", pillar: "skills" }) },
    { label: "Memories", run: () => onSelectNav({ kind: "context", pillar: "memories" }) },
    { label: "Settings", run: onOpenSettings },
  ].filter((a) => a.label.toLowerCase().includes(q.trim().toLowerCase()));

  return (
    <ModalShell open={open} title={t(lang, "commandPalette")} onClose={onClose}>
      <div className="space-y-3">
        <input
          value={q}
          onChange={(e) => setQ(e.target.value)}
          placeholder="Type a command, coordinator, or context..."
          autoFocus
          className="w-full rounded-lg border border-hairline bg-inset px-3 py-2 text-[13px]"
        />
        <div className="max-h-72 space-y-1 overflow-y-auto">
          {actions.map((a) => (
            <button
              key={a.label}
              type="button"
              onClick={() => {
                a.run();
                setQ("");
                onClose();
              }}
              className="flex w-full cursor-pointer items-center gap-2.5 rounded-lg px-3 py-2 text-left text-[13px] text-ink hover:bg-raised"
            >
              {a.icon}
              <span>{a.label}</span>
            </button>
          ))}
        </div>
      </div>
    </ModalShell>
  );
}

/** Ephemeral Side Conversation (⌘⇧K) that never pollutes main transcript history. */
export function SideNoteDialog({
  open,
  lang,
  onClose,
  onCopyToComposer,
}: {
  open: boolean;
  lang: Lang;
  onClose: () => void;
  onCopyToComposer: (text: string) => void;
}) {
  const [note, setNote] = useState("");
  return (
    <ModalShell open={open} title={`${t(lang, "sideNote")} (⌘⇧K)`} onClose={onClose}>
      <div className="space-y-3">
        <p className="text-[12.5px] text-ink-secondary">
          Ephemeral scratchpad — closes cleanly without polluting the main chat transcript.
        </p>
        <textarea
          value={note}
          onChange={(e) => setNote(e.target.value)}
          rows={5}
          autoFocus
          placeholder="Draft a prompt, compare options, or capture a quick note..."
          className="w-full rounded-lg border border-hairline bg-inset p-3 text-[13px]"
        />
        <div className="flex justify-end gap-2">
          <button
            type="button"
            onClick={() => {
              if (note.trim()) {
                onCopyToComposer(note.trim());
                setNote("");
                onClose();
              }
            }}
            className="cursor-pointer rounded-full bg-ink px-3.5 py-1.5 text-[12.5px] font-medium text-app"
          >
            Send to Composer
          </button>
          <button
            type="button"
            onClick={() => {
              setNote("");
              onClose();
            }}
            className="cursor-pointer rounded-full border border-hairline bg-control px-3.5 py-1.5 text-[12.5px]"
          >
            Close
          </button>
        </div>
      </div>
    </ModalShell>
  );
}
