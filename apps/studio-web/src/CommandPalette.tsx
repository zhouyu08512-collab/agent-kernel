import React, { type RefObject, useId, useRef, useState } from "react";
import { BotAvatar } from "./BotAvatar";
import { LIGHT_DISMISS, useDialogOpen } from "./dialogs";
import { HUB_PILLARS, type HubPillar } from "./hub.ts";
import { type Message, translate } from "./i18n.ts";
import { Icon, IconButton, type IconName } from "./icons";
import "./projectCenter.css";
import { type PageId, searchSettings, SETTINGS_PAGES } from "./settingsIndex.ts";
import type { BotProfile, StudioState } from "./store";
import { TeamAvatar } from "./TeamAvatar";
import { useText } from "./usePrefs.ts";

interface Command {
  key: string;
  group: Message;
  label: string;
  hint?: string;
  words: string;
  icon: React.ReactElement;
  run: () => void;
}

interface Actions {
  state: StudioState;
  onOpenTeam: () => void;
  onOpenBot: (bot: BotProfile) => void;
  onOpenThread?: (threadId: string) => void;
  onOpenHub: (pillar: HubPillar) => void;
  onOpenSettings: (page: PageId) => void;
}

const THREADS_AT_FIRST = 6;
const PLACES: Message = "Bot 与频道";
const row = (name: IconName) => <Icon name={name} size={16} />;
const both = (message: Message) => `${message} ${translate("en", message)}`;

function useCommands(actions: Actions, query: string): Command[] {
  const { t, botName, threadTitle } = useText();
  const { state } = actions;
  const asked = query.toLowerCase().split(/\s+/).filter(Boolean);
  const matches = (command: Command) => asked.every((word) => command.words.toLowerCase().includes(word));
  const places: Command[] = [
    {
      key: "team",
      group: PLACES,
      label: `# ${t("项目总群")}`,
      words: both("项目总群"),
      icon: <TeamAvatar roster={state.roster} size={20} mode="idle" />,
      run: actions.onOpenTeam
    },
    ...state.roster.map((bot): Command => ({
      key: `bot-${bot.id}`,
      group: PLACES,
      label: `${botName(bot)} (@${bot.id})`,
      words: `${bot.display_name} ${botName(bot)} @${bot.id}`,
      icon: <BotAvatar botId={bot.id} appearance={bot.appearance} size={20} />,
      run: () => actions.onOpenBot(bot)
    }))
  ];
  const hub = HUB_PILLARS.map((pillar): Command => ({
    key: `hub-${pillar.id}`,
    group: "项目中心",
    label: t(pillar.label),
    words: `${both(pillar.label)} ${both("项目中心")}`,
    icon: row(pillar.icon),
    run: () => actions.onOpenHub(pillar.id)
  }));
  const threads = state.threads
    .filter((thread) => !thread.archived)
    .map((thread): Command => ({
      key: `thread-${thread.thread_id}`,
      group: "话题",
      label: threadTitle(thread.title) || thread.thread_id,
      hint: thread.thread_id === state.activeThreadId ? t("当前") : undefined,
      words: `${thread.title} ${threadTitle(thread.title)}`,
      icon: row("note"),
      run: () => actions.onOpenThread?.(thread.thread_id)
    }));
  const pages = SETTINGS_PAGES.map((page): Command => ({
    key: `page-${page.id}`,
    group: "设置",
    label: t(page.title),
    words: `${both(page.title)} ${both("设置")}`,
    icon: row("settings"),
    run: () => actions.onOpenSettings(page.id)
  }));
  if (asked.length === 0) return [...places, ...hub, ...(actions.onOpenThread ? threads.slice(0, THREADS_AT_FIRST) : []), ...pages];
  const sections = searchSettings(query).map((hit): Command => ({
    key: `section-${hit.page}-${hit.section}`,
    group: "设置",
    label: t(hit.sectionTitle),
    hint: t(hit.pageTitle),
    words: "",
    icon: row("settings"),
    run: () => actions.onOpenSettings(hit.page)
  }));
  return [...[...places, ...hub, ...(actions.onOpenThread ? threads : []), ...pages].filter(matches), ...sections];
}

function Palette({ close, ...actions }: Actions & { close: () => void }): React.ReactElement {
  const { t } = useText();
  const listId = useId();
  const listRef = useRef<HTMLDivElement>(null);
  const [query, setQuery] = useState("");
  const [active, setActive] = useState(0);
  const commands = useCommands(actions, query);
  const at = Math.min(active, commands.length - 1);
  const groups = [...new Set(commands.map((command) => command.group))];

  const move = (next: number) => {
    if (commands.length === 0) return;
    const index = (next + commands.length) % commands.length;
    setActive(index);
    listRef.current?.querySelector(`[data-index="${index}"]`)?.scrollIntoView({ block: "nearest" });
  };
  const choose = (command: Command | undefined) => {
    if (!command) return;
    close();
    command.run();
  };
  const onKeyDown = (e: React.KeyboardEvent) => {
    if (e.nativeEvent.isComposing || e.keyCode === 229) return;
    if (e.key === "ArrowDown") move(at + 1);
    else if (e.key === "ArrowUp") move(at - 1);
    else if (e.key === "Enter") choose(commands[at]);
    else return;
    e.preventDefault();
  };

  return (
    <div className="palette">
      <header className="palette-head">
        <h2>{t("命令面板")}</h2>
        <IconButton icon="close" label={t("关闭")} onClick={close} />
      </header>
      <input
        className="palette-input"
        type="text"
        role="combobox"
        aria-expanded="true"
        aria-controls={listId}
        aria-activedescendant={at >= 0 ? `${listId}-${at}` : undefined}
        aria-label={t("搜索话题、Bot、项目中心和设置")}
        placeholder={t("搜索话题、Bot、项目中心和设置")}
        autoComplete="off"
        spellCheck={false}
        autoFocus
        value={query}
        onChange={(e) => {
          setQuery(e.target.value);
          setActive(0);
          listRef.current?.scrollTo({ top: 0 });
        }}
        onKeyDown={onKeyDown}
      />
      <div ref={listRef} id={listId} className="palette-list" role="listbox" aria-label={t("命令面板")}>
        {commands.length === 0 && <p className="hub-note">{t("没有找到。")}</p>}
        {groups.map((group) => (
          <div key={group} role="group" aria-label={t(group)}>
            {group !== PLACES && <p className="palette-group" aria-hidden="true">{t(group)}</p>}
            {commands.map((command, index) =>
              command.group !== group ? null : (
                <div
                  key={command.key}
                  id={`${listId}-${index}`}
                  className="palette-row"
                  role="option"
                  aria-selected={index === at}
                  data-index={index}
                  data-command={command.key}
                  onPointerMove={() => setActive(index)}
                  onPointerDown={(e) => e.preventDefault()}
                  onClick={() => choose(command)}
                >
                  <span className="palette-icon">{command.icon}</span>
                  <span className="palette-label">{command.label}</span>
                  {command.hint && <span className="hub-meta">{command.hint}</span>}
                </div>
              )
            )}
          </div>
        ))}
      </div>
    </div>
  );
}

export function CommandPalette({ dialogRef, ...actions }: Actions & { dialogRef: RefObject<HTMLDialogElement | null> }): React.ReactElement {
  const { t } = useText();
  const open = useDialogOpen(dialogRef);
  return (
    <dialog ref={dialogRef} className="command-palette" aria-label={t("命令面板")} {...LIGHT_DISMISS}>
      {open && <Palette {...actions} close={() => dialogRef.current?.close()} />}
    </dialog>
  );
}
