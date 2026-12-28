import { type Message, translate } from "./i18n.ts";

interface PageSpec {
  id: string;
  group: Message;
  title: Message;
  about: Message;
  sections: ReadonlyArray<{ id: string; title: Message; words: string }>;
}

export const SETTINGS_PAGES = [
  {
    id: "general",
    group: "应用",
    title: "常规与输入",
    about: "选择界面模式、语言和发送方式",
    sections: [
      { id: "workspace-view", title: "界面工作模式", words: "专注 工程 右侧栏 工具栏" },
      { id: "language", title: "界面语言", words: "中文 english 双语 翻译" },
      { id: "sending", title: "发送快捷键", words: "回车 enter 换行 发送键" },
      { id: "busy", title: "忙碌时回车行为", words: "回复进行中 排队 插话 队列" },
      { id: "speech", title: "Serena 朗读回复", words: "语音朗读 声音 播报" },
      { id: "continuous-voice", title: "连续语音", words: "听写 麦克风 免提 自动发送 voice" },
      { id: "voice-volume", title: "播报音量", words: "音量 声音 大小 volume serena" },
      { id: "voice-speed", title: "播报语速", words: "语速 倍速 快慢 speed serena" },
      { id: "voice-mic", title: "麦克风设备", words: "麦克风 音频 输入 mic device" }
    ]
  },
  {
    id: "appearance",
    group: "应用",
    title: "外观与布局",
    about: "切换主题、颜色、字体、侧栏头像尺寸和分栏宽度",
    sections: [
      { id: "theme", title: "颜色模式", words: "主题 深色 浅色 暗色 夜间 跟随系统 dark light" },
      { id: "theme-preset", title: "主题", words: "预设 grok codex 还原 默认 复制 配色 theme" },
      { id: "accent", title: "强调色", words: "主题色 颜色 按钮 color" },
      { id: "effort-palette", title: "思考深度配色", words: "滑块 钛银墨玉 深空堇紫 熔金琥珀 effort" },
      { id: "background", title: "背景", words: "底色 颜色 canvas" },
      { id: "foreground", title: "前景", words: "文字颜色 正文 对比度 text" },
      { id: "ui-font", title: "界面字体", words: "字体 inter sf mono 等宽 font" },
      { id: "avatars", title: "侧栏机器人头像尺寸", words: "bot 角色 大小 24 28 32" },
      { id: "rails", title: "重置分栏宽度", words: "左栏 右栏 栏宽 恢复 布局" },
      {
        id: "advanced-look",
        title: "高级",
        words: "界面字号 内容字号 代码字号 字号 减少动态效果 动画 界面字体粗细 字重 内容字体 font size motion weight"
      }
    ]
  },
  {
    id: "shortcuts",
    group: "应用",
    title: "键盘快捷键",
    about: "应用和输入框的常用快捷键",
    sections: [
      { id: "global-keys", title: "常用快捷键", words: "全局 command ctrl 键盘" },
      { id: "composer-keys", title: "输入框按键", words: "回车 换行 斜杠 命令 点名 文件" }
    ]
  },
  {
    id: "accounts",
    group: "账号与额度",
    title: "账号与 API",
    about: "管理官方账号和自定义 API，登录资料分开存放",
    sections: [
      { id: "account-list", title: "已有账号", words: "登录 检测 模型 刷新 删除 codex claude gemini antigravity" },
      { id: "add-account", title: "添加账号", words: "新建 自定义 api key 密钥 端点 endpoint" }
    ]
  },
  {
    id: "usage",
    group: "账号与额度",
    title: "额度与用量",
    about: "查看各账号的剩余额度和重置时间",
    sections: [
      { id: "quota", title: "账号额度", words: "余量 剩余 重置 限额 quota" },
      { id: "chat-usage", title: "普通对话用量", words: "token 轮数 统计" }
    ]
  },
  {
    id: "models",
    group: "编码与模型",
    title: "模型与调度",
    about: "选择模型、调度方式和费用策略",
    sections: [
      { id: "current-model", title: "下一条消息使用", words: "当前选型 通道 账号 模型 思考深度 effort" },
      { id: "schedule", title: "调度模式", words: "自动选模型 手动 均衡 质量 schedule balanced quality" },
      { id: "billing", title: "费用策略", words: "订阅 付费 赠送 计费 api" },
      { id: "default-owner", title: "新群聊默认负责人", words: "角色 bot 只读 路由" },
      { id: "auto-review", title: "自动盲审", words: "审查 跨厂商 盲审 额度 自动 review" },
      { id: "capabilities", title: "模型能力", words: "支持 思考深度 列表 排行榜 密钥 智能 成本" }
    ]
  },
  {
    id: "bots",
    group: "编码与模型",
    title: "Bot 配置",
    about: "自定义 Bot 的形象、指令、模型和工具",
    sections: [{ id: "bot-editor", title: "协同 Bot 列表", words: "角色 新建 编辑 删除 头像 造型 指令 工具" }]
  },
  {
    id: "projects",
    group: "编码与模型",
    title: "项目与 Worktrees",
    about: "管理项目文件夹和并行工作树",
    sections: [
      { id: "project-list", title: "项目", words: "工作区 切换 添加 路径 文件夹" },
      { id: "worktrees", title: "并行工作树", words: "git worktree 分支 回收 合并预检 孤儿 清理" }
    ]
  },
  {
    id: "hyperdive",
    group: "执行与诊断",
    title: "HyperDive",
    about: "配置独立桌面控制程序的快捷键、速度、安全确认与光标外观",
    sections: [
      { id: "hyperdive-general", title: "常规控制", words: "hyperdive 快捷键 模型速度 鼠标速度 自定义指令 悬浮胶囊" },
      { id: "hyperdive-safety", title: "交互与安全", words: "hyperdive 打字 安全确认 纯视觉 光标 多会话 清空记忆" }
    ]
  },
  {
    id: "tasks",
    group: "执行与诊断",
    title: "任务运行与编排",
    about: "查看正在运行的回复、队列和任务预算",
    sections: [
      { id: "host-access", title: "本机操作权限", words: "权限 沙箱 请求批准 帮我批准 完全访问权限 授权 项目外 命令 记住 access permissions approval" },
      { id: "current-reply", title: "当前回复", words: "停止 取消 生成 刷新" },
      { id: "loop", title: "本话题的循环控制", words: "暂停 继续 恢复 交接 上下文" },
      { id: "queue", title: "排队的消息", words: "队列 待发" },
      { id: "unresolved", title: "崩溃后待核对的动作", words: "恢复 未决 副作用" },
      { id: "budgets", title: "任务预算", words: "上限 用量 根任务" }
    ]
  },
  {
    id: "diagnostics",
    group: "执行与诊断",
    title: "自动进化与诊断",
    about: "检查本机工具、语音、系统权限和外发记录",
    sections: [
      { id: "local-activity", title: "本机操作记录", words: "日志 回放 诊断 操作记录 隐私 HyperDive" },
      { id: "clis", title: "官方命令行工具", words: "cli codex claude gemini antigravity 安装 检测" },
      { id: "voice-engines", title: "声音引擎", words: "语音 听写 serena 声纹 模型 离线" },
      { id: "voice-check", title: "离线语音自检", words: "声音 测试 loopback" },
      { id: "hyperdive-check", title: "HyperDive 自检", words: "doctor 权限 桌面 屏幕 辅助功能" },
      { id: "storage", title: "附件与证据占用", words: "磁盘 空间 清理 附件 证据 截图 storage" },
      { id: "egress", title: "外发记录", words: "出站 哈希链 篡改 复核 egress" },
      { id: "about", title: "版本判定", words: "产品 发布 授权 工作区 使命" }
    ]
  }
] as const satisfies ReadonlyArray<PageSpec>;

export type PageId = (typeof SETTINGS_PAGES)[number]["id"];
export type SectionId = (typeof SETTINGS_PAGES)[number]["sections"][number]["id"];

export interface SettingsHit {
  page: PageId;
  pageTitle: Message;
  section: SectionId;
  sectionTitle: Message;
}

const HITS = SETTINGS_PAGES.flatMap((page) =>
  page.sections.map((section) => ({
    hit: { page: page.id, pageTitle: page.title, section: section.id, sectionTitle: section.title } as SettingsHit,
    text: [page.title, section.title, translate("en", page.title), translate("en", section.title), section.words]
      .join(" ")
      .toLowerCase()
  }))
);

export function searchSettings(query: string): SettingsHit[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (words.length === 0) return [];
  return HITS.filter(({ text }) => words.every((word) => text.includes(word))).map(({ hit }) => hit);
}

export function sectionTitle(id: SectionId): Message {
  return HITS.find(({ hit }) => hit.section === id)!.hit.sectionTitle;
}
