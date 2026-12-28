/**
 * Emoji glyph for a tag chip.
 *
 * Tags are stored as plain strings (`长文本`, `sensitive`, `apikey` …) and are
 * matched by `tag:<name>` in search, so the emoji is presentation only: it is
 * never written into the tag value, never sent to the backend and never part of
 * the aria-label. `tagEmoji()` is the single source of truth so the header
 * picker, the item chips and the tag sidebar always agree.
 */

/** Exact matches, keyed by lower-cased trimmed tag name. */
const EXACT_EMOJI: Record<string, string> = {
  // --- shape tags (src-tauri/src/services/auto_tag.rs SHAPE_TAGS) ---
  "长文本": "📄",
  "ai提示词": "✨",
  "文件夹地址": "📁",
  "emoji": "😀",

  // --- official content tags ---
  sensitive: "🔒",
  "密码": "🔐",
  "网站": "🌐",
  "手机号": "📱",
  "邮箱": "✉️",
  apikey: "🔑",
  "网盘": "☁️",
  "纯数字": "🔢",
  "纯字母": "🔤",
  "数字字母": "🔡",

  // --- content types ---
  "文本": "📝",
  "文本片段": "📝",
  "富文本": "📋",
  "图片": "🖼️",
  "图像": "🖼️",
  "文件": "📎",
  "链接": "🔗",
  url: "🔗",
  "网址": "🔗",
  "代码": "💻",
  "视频": "🎬",
  "音频": "🎵",
  "录音": "🎙️",
  "excel": "📊",
  "表格": "📊",
  "word": "📘",
  "文档": "📘",
  "ppt": "📽️",
  "演示": "📽️",
  pdf: "📕",
  "压缩包": "🗜️",
  markdown: "📝",
  python: "🐍",
  html: "🌐",
  json: "🧾",
  sql: "🗄️",
  shell: "⌨️",
  "命令": "⌨️",

  // --- everyday buckets people create by hand ---
  "金额": "💰",
  "价格": "💰",
  "账单": "🧾",
  "日期": "📅",
  "时间": "⏰",
  "地址": "📍",
  "位置": "📍",
  "人名": "👤",
  "姓名": "👤",
  "联系人": "👥",
  "身份证": "🪪",
  "银行卡": "💳",
  "卡号": "💳",
  "颜色": "🎨",
  "工作": "💼",
  "学习": "📚",
  "待办": "✅",
  "笔记": "🗒️",
  "备注": "🗒️",
  "重要": "⭐",
  "紧急": "🚨",
  "临时": "🧊",
  "想法": "💡",
  "灵感": "💡",
  "购物": "🛒",
  "旅行": "🧳",
  "健康": "🩺",
  "账号": "👤",
  "凭证": "🔐",
  "密钥": "🔑",
  token: "🔑",
};

/** Keyword fallbacks, checked in order — first hit wins. */
const KEYWORD_EMOJI: ReadonlyArray<readonly [RegExp, string]> = [
  [/api[\s_-]?key|secret|token|密钥|凭证/, "🔑"],
  [/密码|口令|password|passwd|pwd/, "🔐"],
  [/邮箱|邮件|email|mail/, "✉️"],
  [/手机|电话|号码|phone|mobile/, "📱"],
  [/身份证|证件|护照|id\s?card/, "🪪"],
  [/银行卡|卡号|支付|credit|bank/, "💳"],
  [/网址|网站|域名|链接|url|link|http/, "🔗"],
  [/网盘|云盘|云|cloud|drive/, "☁️"],
  [/图片|图像|截图|image|photo|pic/, "🖼️"],
  [/视频|影片|video|movie/, "🎬"],
  [/音频|音乐|audio|music|voice/, "🎵"],
  [/代码|code|脚本|script|程序/, "💻"],
  [/命令|终端|terminal|shell|cmd/, "⌨️"],
  [/文件|目录|路径|folder|file|path/, "📁"],
  [/表格|数据|excel|sheet|csv/, "📊"],
  [/文档|word|doc|report/, "📘"],
  [/ppt|演示|幻灯片|slide/, "📽️"],
  [/pdf/, "📕"],
  [/压缩|zip|rar|7z|archive/, "🗜️"],
  [/数字|number|digit/, "🔢"],
  [/字母|letter|alpha/, "🔤"],
  [/金额|价格|钱|费用|price|money|cost/, "💰"],
  [/日期|时间|date|time/, "📅"],
  [/地址|位置|城市|address|location|city/, "📍"],
  [/人名|姓名|联系人|contact|person|name/, "👤"],
  [/文本|文字|text|note|笔记/, "📝"],
  [/敏感|隐私|private|secret|sensitive/, "🔒"],
  [/(^|[^a-z])ai([^a-z]|$)|提示词|prompt/, "✨"],
  [/重要|收藏|star|fav/, "⭐"],
  [/待办|任务|todo|task/, "✅"],
  [/工作|项目|work|project/, "💼"],
  [/学习|资料|study|learn/, "📚"],
];

const FALLBACK_EMOJI = "🏷️";

/** Emoji shown in front of a tag name. Never empty. */
export const tagEmoji = (tag: string): string => {
  const trimmed = tag.trim();
  if (!trimmed) return FALLBACK_EMOJI;

  const lower = trimmed.toLowerCase();
  if (Object.prototype.hasOwnProperty.call(EXACT_EMOJI, lower)) return EXACT_EMOJI[lower];

  for (const [pattern, emoji] of KEYWORD_EMOJI) {
    if (pattern.test(lower)) return emoji;
  }
  return FALLBACK_EMOJI;
};
