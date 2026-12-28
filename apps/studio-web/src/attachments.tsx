import React, { useEffect, useState } from "react";
import { Icon } from "./icons";
import { AttachmentView, studioStore, describeError } from "./store";
import { say } from "./say.ts";
import { useText } from "./usePrefs.ts";

export const MAX_ATTACHMENT_BYTES = 10 * 1024 * 1024;

export async function uploadAttachment(file: File): Promise<AttachmentView> {
  if (file.size > MAX_ATTACHMENT_BYTES) throw new Error(say("{name}：超过 10MB 上限", { name: file.name }));
  const name = file.name || say("粘贴的图片.png");
  try {
    const added = await studioStore.api<AttachmentView>(`/api/attachments?name=${encodeURIComponent(name)}`, {
      method: "POST",
      headers: { "Content-Type": "application/octet-stream" },
      body: file
    });
    if (added.kind !== "image") throw new Error("file_attachments_not_supported_yet");
    return added;
  } catch (err) {
    throw new Error(`${name}：${describeError(err)}`);
  }
}

export function formatBytes(size: number): string {
  return size < 1024 * 1024 ? `${Math.max(1, Math.round(size / 1024))} KB` : `${(size / 1024 / 1024).toFixed(1)} MB`;
}

function useAttachmentUrl(attachment: AttachmentView): string | null {
  const [url, setUrl] = useState<string | null>(null);
  useEffect(() => {
    if (attachment.kind !== "image") return;
    let objectUrl: string | null = null;
    let current = true;
    void studioStore
      .fetchBlob(`/api/attachments/${encodeURIComponent(attachment.attachment_id)}`)
      .then((blob) => {
        if (!current) return;
        objectUrl = URL.createObjectURL(blob);
        setUrl(objectUrl);
      })
      .catch(() => undefined);
    return () => {
      current = false;
      if (objectUrl) URL.revokeObjectURL(objectUrl);
    };
  }, [attachment.attachment_id, attachment.kind]);
  return url;
}

function AttachmentChip({
  attachment,
  onRemove
}: {
  attachment: AttachmentView;
  onRemove?: () => void;
}): React.ReactElement {
  const { t } = useText();
  const url = useAttachmentUrl(attachment);
  return (
    <li className="attachment">
      {url ? <img src={url} alt={attachment.name} /> : <Icon name={attachment.kind === "image" ? "image" : "file"} />}
      <span className="attachment-name">{attachment.name}</span>
      <span className="note note-small">{formatBytes(attachment.size)}</span>
      {onRemove && (
        <button type="button" className="icon-btn" aria-label={t("移除 {name}", { name: attachment.name })} onClick={onRemove}>
          <Icon name="close" size={13} />
        </button>
      )}
    </li>
  );
}

export function AttachmentList({
  attachments,
  onRemove
}: {
  attachments: AttachmentView[];
  onRemove?: (id: string) => void;
}): React.ReactElement | null {
  const { t } = useText();
  if (attachments.length === 0) return null;
  return (
    <ul className="attachment-list" aria-label={t("附件")}>
      {attachments.map((a) => (
        <AttachmentChip
          key={a.attachment_id}
          attachment={a}
          onRemove={onRemove ? () => onRemove(a.attachment_id) : undefined}
        />
      ))}
    </ul>
  );
}
