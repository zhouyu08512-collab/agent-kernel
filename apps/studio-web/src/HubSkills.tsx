import React, { useEffect, useState } from "react";
import { HubHead, HubSection } from "./hubKit.tsx";
import type { Message } from "./i18n.ts";
import { Icon } from "./icons";
import { joinText } from "./say.ts";
import { type ContextBillReport, describeError, type GovernedMethodPack, type GovernedSkill, type StudioState, studioStore } from "./store";
import { useText } from "./usePrefs.ts";

type Status = GovernedSkill["status"];
type Importing = "skill" | "pack" | null;
type Act = (work: () => Promise<void>, done: string) => Promise<boolean>;

const STATUS: Record<Status, Message> = {
  staged: "待审批",
  enabled: "已启用",
  disabled: "已停用",
  rejected: "已拒绝"
};

const words = (text: string) =>
  text
    .split(/[,，]/)
    .map((word) => word.trim())
    .filter(Boolean);

function StatusPill({ status }: { status: Status }): React.ReactElement {
  const { t } = useText();
  return (
    <span className="hub-status" data-status={status}>
      {t(STATUS[status])}
    </span>
  );
}

function ImportSkill({ act, onDone }: { act: Act; onDone: () => void }): React.ReactElement {
  const { t } = useText();
  const [id, setId] = useState("");
  const [title, setTitle] = useState("");
  const [roles, setRoles] = useState("partner,engineer");
  const [tools, setTools] = useState("read_file");
  const [body, setBody] = useState("");
  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    const skill = id.trim();
    if (!skill || !body.trim()) return;
    const saved = await act(
      () =>
        studioStore.stageSkill({
          skill_id: skill,
          title: title.trim() || skill,
          applies_to: words(roles),
          requires_tools: words(tools),
          body,
          referenced_in_index: true
        }),
      t("已暂存技能 {id}（待全文审批）", { id: skill })
    );
    if (saved) onDone();
  };
  return (
    <form className="hub-form" onSubmit={(e) => void submit(e)}>
      <div className="hub-form-grid">
        <label htmlFor="stage-skill-id">{t("技能标识")}</label>
        <input id="stage-skill-id" className="hub-input" value={id} onChange={(e) => setId(e.target.value)} placeholder="commit-style" required />
        <label htmlFor="stage-skill-title">{t("技能标题")}</label>
        <input id="stage-skill-title" className="hub-input" value={title} onChange={(e) => setTitle(e.target.value)} />
        <label htmlFor="stage-skill-roles">{t("适用角色列表")}</label>
        <input id="stage-skill-roles" className="hub-input" value={roles} onChange={(e) => setRoles(e.target.value)} />
        <label htmlFor="stage-skill-tools">{t("依赖工具列表")}</label>
        <input id="stage-skill-tools" className="hub-input" value={tools} onChange={(e) => setTools(e.target.value)} />
      </div>
      <textarea
        id="stage-skill-body"
        className="hub-textarea"
        rows={6}
        aria-label={t("技能正文")}
        placeholder={t("粘贴 Markdown 技能正文，审批前会完整展示")}
        value={body}
        onChange={(e) => setBody(e.target.value)}
        required
      />
      <div className="pc-actions">
        <button type="submit" className="btn btn-primary">{t("暂存技能")}</button>
        <button type="button" className="btn" onClick={onDone}>{t("取消")}</button>
      </div>
    </form>
  );
}

function ImportPack({ act, onDone }: { act: Act; onDone: () => void }): React.ReactElement {
  const { t } = useText();
  const [id, setId] = useState("");
  const [domain, setDomain] = useState("general");
  const [step, setStep] = useState("");
  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    const pack = id.trim();
    if (!pack || !step.trim()) return;
    const saved = await act(
      () =>
        studioStore.stageMethodPack({
          schema_version: 1,
          id: pack,
          domain: domain.trim() || "general",
          version: "1.0.0",
          license: "MIT",
          provenance: {
            source_name: "Studio Manual Stage",
            url_or_ref: `local://${pack}`,
            verified_at: new Date().toISOString().slice(0, 10)
          },
          applicability_conditions: [t("手动暂存并核验")],
          terminology_map: [],
          decisive_questions: [],
          workflow_steps: [step.trim()],
          pitfalls_counterexamples: [t("未经确认直接执行副作用")],
          verification_checks: [t("输出可判断小样")],
          requires_user_approval_before_side_effect: true
        }),
      t("已暂存方法包 {id}", { id: pack })
    );
    if (saved) onDone();
  };
  return (
    <form className="hub-form" onSubmit={(e) => void submit(e)}>
      <div className="hub-form-grid">
        <label htmlFor="stage-pack-id">{t("方法包标识")}</label>
        <input id="stage-pack-id" className="hub-input" value={id} onChange={(e) => setId(e.target.value)} placeholder="captions" required />
        <label htmlFor="stage-pack-domain">{t("方法包领域")}</label>
        <input id="stage-pack-domain" className="hub-input" value={domain} onChange={(e) => setDomain(e.target.value)} />
        <label htmlFor="stage-pack-step">{t("核心步骤")}</label>
        <input id="stage-pack-step" className="hub-input" value={step} onChange={(e) => setStep(e.target.value)} required />
      </div>
      <div className="pc-actions">
        <button type="submit" className="btn btn-primary">{t("暂存方法包")}</button>
        <button type="button" className="btn" onClick={onDone}>{t("取消")}</button>
      </div>
    </form>
  );
}

function Entry({
  id,
  title,
  meta,
  status,
  body,
  sha,
  builtin = false,
  estop,
  onApprove,
  onDisable,
  onReject
}: {
  id: string;
  title: string;
  meta: string;
  status: Status;
  body: string;
  sha: string;
  builtin?: boolean;
  estop: boolean;
  onApprove: () => void;
  onDisable: () => void;
  onReject?: () => void;
}): React.ReactElement {
  const { t } = useText();
  const [open, setOpen] = useState(status === "staged");
  return (
    <li className="hub-item" data-entry={id}>
      <div className="hub-item-head">
        <div className="hub-item-text">
          <div className="hub-item-title">
            <strong>{title}</strong>
            <StatusPill status={status} />
            {builtin && <span className="pc-tag">{t("内置")}</span>}
          </div>
          <p className="hub-meta">{meta}</p>
        </div>
        <button type="button" className="btn hub-btn" aria-expanded={open} onClick={() => setOpen(!open)}>
          <span>{t("全文")}</span>
          <Icon name={open ? "chevronDown" : "chevronRight"} size={13} />
        </button>
      </div>
      {open && (
        <>
          <pre className="pc-pre">{body}</pre>
          <p className="hub-meta">SHA-256 {sha}</p>
          <div className="pc-actions">
            {status !== "enabled" && (
              <button type="button" className="btn btn-primary hub-btn" disabled={estop} onClick={onApprove}>
                {t("读完全文，批准启用")}
              </button>
            )}
            {status === "enabled" && !builtin && (
              <button type="button" className="btn hub-btn" onClick={onDisable}>
                {t("停用")}
              </button>
            )}
            {status === "staged" && onReject && (
              <button type="button" className="btn hub-btn" onClick={onReject}>
                {t("拒绝")}
              </button>
            )}
          </div>
        </>
      )}
    </li>
  );
}

function ContextBill({ bill }: { bill: ContextBillReport }): React.ReactElement {
  const { t } = useText();
  return (
    <HubSection
      title={t("上下文占用")}
      note={t("常驻内容每轮都会带入对话，超过上限时需要精简")}
      aside={
        <span className="hub-status" data-status={bill.passed ? "enabled" : "staged"}>
          {bill.passed ? t("通过") : t("超限或违规")}
        </span>
      }
    >
      <dl className="hub-list hub-facts">
        <div>
          <dt>{t("常驻内容")}</dt>
          <dd>{t("{used} / {max} 字节", { used: bill.always_on_utf8_bytes, max: bill.max_always_on_utf8_bytes })}</dd>
        </div>
        <div>
          <dt>{t("估算 Token")}</dt>
          <dd>{`${bill.always_on_estimated_tokens} / ${bill.max_always_on_tokens}`}</dd>
        </div>
        <div>
          <dt>{t("总装配")}</dt>
          <dd>{t("{used} / {max} 字节", { used: bill.assembled_utf8_bytes, max: bill.max_assembled_utf8_bytes })}</dd>
        </div>
      </dl>
      {bill.violations.length > 0 && <p className="pc-error">{t("违规：{items}", { items: joinText(bill.violations, "；") })}</p>}
    </HubSection>
  );
}

function PackEntry({ item, estop, act }: { item: GovernedMethodPack; estop: boolean; act: Act }): React.ReactElement {
  const { t } = useText();
  const { pack } = item;
  return (
    <Entry
      id={pack.id}
      title={pack.id}
      meta={`${pack.domain} · v${pack.version} · ${pack.license}`}
      status={item.status}
      body={JSON.stringify(pack, null, 2)}
      sha={item.body_sha256}
      builtin={item.is_builtin}
      estop={estop}
      onApprove={() => void act(() => studioStore.approveMethodPack(pack.id, item.body_sha256), t("已启用方法包 {id}", { id: pack.id }))}
      onDisable={() => void act(() => studioStore.disableMethodPack(pack.id), t("已停用方法包 {id}", { id: pack.id }))}
    />
  );
}

export function SkillsPage({ state }: { state: StudioState }): React.ReactElement {
  const { t } = useText();
  const [importing, setImporting] = useState<Importing>(null);
  const [message, setMessage] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const { governedSkills: skills, governedMethodPacks: packs, estopEngaged: estop } = state;
  useEffect(() => {
    void studioStore.refreshSkills();
  }, [state.activeWorkspaceId]);

  const act: Act = async (work, done) => {
    setError(null);
    setMessage(null);
    try {
      await work();
      setMessage(done);
      return true;
    } catch (err) {
      setError(describeError(err));
      return false;
    }
  };
  const toggle = (kind: Importing) => setImporting(importing === kind ? null : kind);

  return (
    <>
      <HubHead name={t("技能")} note={t("导入的技能默认待审批，读完全文批准后才会生效")}>
        <button type="button" className="btn btn-primary" aria-expanded={importing === "skill"} onClick={() => toggle("skill")}>
          <Icon name="plus" size={14} />
          <span>{t("导入技能")}</span>
        </button>
        <button type="button" className="btn" aria-expanded={importing === "pack"} onClick={() => toggle("pack")}>
          {t("导入方法包")}
        </button>
      </HubHead>
      {importing === "skill" && <ImportSkill act={act} onDone={() => setImporting(null)} />}
      {importing === "pack" && <ImportPack act={act} onDone={() => setImporting(null)} />}
      {message && <p className="hub-note" role="status">{message}</p>}
      {error && <p role="alert" className="pc-error">{error}</p>}
      {skills.length === 0 ? (
        <p className="hub-empty">{t("还没有技能，点右上角“导入技能”添加。")}</p>
      ) : (
        <ul role="list" className="hub-list">
          {skills.map((s) => (
            <Entry
              key={`${s.skill_id}-${s.status}`}
              id={s.skill_id}
              title={s.title || s.skill_id}
              meta={t("角色：{roles} · 工具：{tools} · 索引引用：{indexed}", {
                roles: s.applies_to.join(", ") || t("无"),
                tools: s.requires_tools.join(", ") || t("无"),
                indexed: s.referenced_in_index ? t("是") : t("否（死技能）")
              })}
              status={s.status}
              body={s.body}
              sha={s.body_sha256}
              estop={estop}
              onApprove={() => void act(() => studioStore.approveSkill(s.skill_id, s.body_sha256), t("已批准并启用技能 {id}", { id: s.skill_id }))}
              onDisable={() => void act(() => studioStore.disableSkill(s.skill_id), t("已停用技能 {id}", { id: s.skill_id }))}
              onReject={() => void act(() => studioStore.disableSkill(s.skill_id, true), t("已拒绝技能 {skillId}", { skillId: s.skill_id }))}
            />
          ))}
        </ul>
      )}
      <HubSection title={t("方法包 ({count})", { count: packs.length })} note={t("搭档按这些步骤给建议，同样要批准后才会使用")}>
        {packs.length === 0 ? (
          <p className="hub-empty">{t("还没有方法包。")}</p>
        ) : (
          <ul role="list" className="hub-list">
            {packs.map((item) => (
              <PackEntry key={`${item.pack.id}-${item.status}`} item={item} estop={estop} act={act} />
            ))}
          </ul>
        )}
      </HubSection>
      {state.contextBill && <ContextBill bill={state.contextBill} />}
    </>
  );
}
