export const EN_SCHEDULE = {
  调度: "Model choice",
  手动: "Manual",
  均衡: "Balanced",
  质量: "Quality",
  "一直用你选的模型。": "Always uses the model you picked.",
  "每个话题开始时，先问一个又快又便宜的模型该用谁，再选够好里最省的。":
    "At the start of a thread, asks a fast, cheap model which one fits, then takes the most economical one that is good enough.",
  "每个话题开始时，选你的账号里最聪明的模型。": "At the start of a thread, takes the most capable model your accounts offer.",
  "正在挑选模型…": "Choosing a model…",
  "没有可用的排行榜数据，这次用了你当前选的模型。请在「设置 → 模型与调度」里检查密钥，并在「账号与 API」里刷新模型。":
    "There is no usable leaderboard data, so your current model was used. Check the key under Settings → Models and routing, and refresh the models under Accounts and API.",
  "{preset}：这个话题使用 {model}。": "{preset}: this thread uses {model}.",
  "顾问模型没有给出建议，已按规则选择。": "The advising model gave no answer, so the rule decided.",
  "自动选模型时，只从你已登录账号报告的模型里选，不会改用付费通道。话题开始后不再换模型；你随时可以手动改。":
    "Automatic choice uses only the models your signed-in accounts report and never switches to a paid channel. A thread keeps its model once it has begun; you can change it by hand at any time.",
  排行榜密钥: "Leaderboard key",
  "在 Artificial Analysis 注册后免费获取，每天最多自动更新一次。密钥只存在本机。":
    "Free after signing up at Artificial Analysis. Updated automatically at most once a day. The key stays on this Mac.",
  获取密钥: "Get a key",
  删除密钥: "Delete key",
  确认删除: "Delete",
  "已删除密钥和排行榜数据。": "The key and the leaderboard data were deleted.",
  "已保存密钥并更新排行榜。": "Key saved and leaderboard updated.",
  排行榜数据: "Leaderboard data",
  "还没有数据。": "No data yet.",
  "更新于 {day}。": "Updated on {day}.",
  "更新于 {day}，已超过 30 天，不再用来自动选模型。":
    "Updated on {day}. That is more than 30 days ago, so it is no longer used to choose models.",
  立即更新: "Update now",
  "已更新排行榜。": "Leaderboard updated.",
  智能: "Intelligence",
  每项任务成本: "Cost per task",
  用时: "Time",
  "{seconds} 秒": "{seconds} s",
  "成本是按 API 价格估算的，用订阅时不会另外收费，只用来比较。":
    "Cost is estimated from API prices. With a subscription you are not charged for it; it only serves to compare.",
  "数据来源：Artificial Analysis": "Data from Artificial Analysis",
  "排行榜里没有对应数据，不参与自动选择：{names}": "Not on the leaderboard and therefore never chosen automatically: {names}"
} as const;
