import React, { useState } from "react";
import { CustomSelect } from "./CustomSelect";
import { studioStore } from "./store";
import { useText } from "./usePrefs.ts";

const VENDORS = ["openai", "google", "anthropic"].map((v) => ({ value: v, label: v }));
const SEVERITIES = ["blocker", "major", "minor", "nit"].map((v) => ({ value: v, label: v }));

export function ReviewCheckCard(): React.ReactElement {
  const { t } = useText();
  const [revAuthorVendor, setRevAuthorVendor] = useState("openai");
  const [revReviewerVendor, setRevReviewerVendor] = useState("google");
  const [revChangedLines, setRevChangedLines] = useState(140);
  const [revTouchesSeam, setRevTouchesSeam] = useState(true);
  const [revFilePath, setRevFilePath] = useState("Cargo.toml");
  const [revLineNumber, setRevLineNumber] = useState(1);
  const [revQuotedLine, setRevQuotedLine] = useState("[workspace]");
  const [revSeverity, setRevSeverity] = useState("minor");
  const [revMessage, setRevMessage] = useState(t("核验首行落盘引用"));
  const [reviewResultJson, setReviewResultJson] = useState<string | null>(null);

  const handleVerifyReview = async (e: React.FormEvent) => {
    e.preventDefault();
    try {
      const res = await studioStore.api<Record<string, unknown>>("/api/review/verify", {
        method: "POST",
        body: JSON.stringify({
          author_vendor: revAuthorVendor,
          changed_prod_lines: Number(revChangedLines),
          touches_security_or_seam: revTouchesSeam,
          findings: [
            {
              finding_id: `rev-${Date.now()}`,
              reviewer_vendor: revReviewerVendor,
              file_path: revFilePath.trim(),
              line_number: Number(revLineNumber),
              quoted_source_line: revQuotedLine,
              severity: revSeverity,
              message: revMessage.trim()
            }
          ]
        })
      });
      setReviewResultJson(JSON.stringify(res, null, 2));
    } catch (err) {
      setReviewResultJson(
        JSON.stringify({ ok: false, error: err instanceof Error ? err.message : String(err) }, null, 2)
      );
    }
  };
  return (
<div className="inspector-card">
                  <h2 className="section-heading">{t("跨厂商结构化审查防幻觉（±2 行落盘核验）")}</h2>
                  <form onSubmit={handleVerifyReview} className="field-group">
                    <div className="inline-grid-2">
                      <div className="field-group">
                        <label htmlFor="rev-author">{t("作者厂商")}</label>
                        <CustomSelect id="rev-author" value={revAuthorVendor} onChange={setRevAuthorVendor} options={VENDORS} />
                      </div>
                      <div className="field-group">
                        <label htmlFor="rev-reviewer">{t("审查者厂商")}</label>
                        <CustomSelect id="rev-reviewer" value={revReviewerVendor} onChange={setRevReviewerVendor} options={VENDORS} />
                      </div>
                      <div className="field-group">
                        <label htmlFor="rev-lines">{t("生产代码改动行数")}</label>
                        <input
                          id="rev-lines"
                          type="number"
                          min={0}
                          value={revChangedLines}
                          onChange={(e) => setRevChangedLines(Number(e.target.value))}
                        />
                      </div>
                      <div className="field-group">
                        <label htmlFor="rev-sev">{t("级别")}</label>
                        <CustomSelect id="rev-sev" value={revSeverity} onChange={setRevSeverity} options={SEVERITIES} />
                      </div>
                    </div>
                    <label className="checkbox-row" htmlFor="rev-seam">
                      <input
                        id="rev-seam"
                        type="checkbox"
                        checked={revTouchesSeam}
                        onChange={(e) => setRevTouchesSeam(e.target.checked)}
                      />
                      <span>{t("触及安全 / 契约边界（强制跨厂商复核）")}</span>
                    </label>
                    <label htmlFor="rev-file">{t("目标文件相对路径")}</label>
                    <input
                      id="rev-file"
                      type="text"
                      value={revFilePath}
                      onChange={(e) => setRevFilePath(e.target.value)}
                      required
                    />
                    <div className="inline-grid-2">
                      <div className="field-group">
                        <label htmlFor="rev-lineno">{t("行号")}</label>
                        <input
                          id="rev-lineno"
                          type="number"
                          min={1}
                          value={revLineNumber}
                          onChange={(e) => setRevLineNumber(Number(e.target.value))}
                          required
                        />
                      </div>
                      <div className="field-group">
                        <label htmlFor="rev-quote">{t("原文引用片段")}</label>
                        <input
                          id="rev-quote"
                          type="text"
                          value={revQuotedLine}
                          onChange={(e) => setRevQuotedLine(e.target.value)}
                          required
                        />
                      </div>
                    </div>
                    <label htmlFor="rev-msg">{t("审查说明")}</label>
                    <input
                      id="rev-msg"
                      type="text"
                      value={revMessage}
                      onChange={(e) => setRevMessage(e.target.value)}
                      required
                    />
                    <button type="submit" className="btn btn-primary">
                      {t("校验审查结论")}
                    </button>
                  </form>
                  {reviewResultJson && (
                    <pre className="json-pre">
                      {reviewResultJson}
                    </pre>
                  )}
                </div>
  );
}
