use regex::Regex;
use std::sync::OnceLock;

/// Official auto-classification tags. Seeded into `saved_tags` and assigned
/// automatically to clipboard entries by content inspection. They are not part
/// of SENSITIVE_TAGS: they never trigger encryption, they only group entries.
pub const OFFICIAL_AUTO_TAGS: &[&str] = &["网站", "手机号", "邮箱", "apikey", "网盘"];

/// Category tags in priority order: `classify_auto_tags` assigns at most ONE
/// category tag per entry (highest priority wins), and every categorized entry
/// also carries "sensitive" — sensitive is the superset of all category tags.
const CATEGORY_PRIORITY: &[&str] = &["apikey", "手机号", "邮箱", "网盘", "网站"];

/// Composition tags, assigned only when NO category tag matched: they bucket
/// the leftovers ("未识别") by character makeup so opaque tokens — order ids,
/// hashes, invite codes — stay groupable. They never imply "sensitive": they
/// only group, they do not encrypt.
pub const COMPOSITION_TAGS: &[&str] = &["纯数字", "纯字母", "数字字母"];

/// Shape tags describe *what kind of text* the entry is, independent of the
/// category/composition buckets above: a long document, an AI prompt, a pasted
/// folder address or a run of emoji are identified here so they can be filtered
/// ("tag:长文本") instead of hunted for by keyword. Like composition tags they
/// only group — they never imply "sensitive" and never trigger encryption.
pub const SHAPE_TAGS: &[&str] = &["长文本", "AI提示词", "文件夹地址", "emoji"];

/// Content at least this many characters (CJK characters, not bytes) counts as
/// 长文本. Ordinary clipboard text — a sentence, a token, a path — stays far
/// below; a paragraph or two already crosses it.
pub const LONG_TEXT_MIN_CHARS: usize = 200;

/// Shortest content that can be an AI prompt. Below this, "请帮我..." is just
/// everyday phrasing and tagging it would bury the real prompts.
const PROMPT_MIN_CHARS: usize = 40;

/// Prompt shape (role, task, output format) is declared at the top, so only the
/// head of a long document is scanned.
const PROMPT_SCAN_MAX_CHARS: usize = 4000;
/// Upper bound for the prompt judgement. A prompt longer than this is a pasted
/// page or a document, not something someone wrote to hand to a model.
const PROMPT_MAX_CHARS: usize = 12_000;
/// A prompt opens with its ask. Answers, docs and articles also use 请/不要
/// somewhere in the body, so the imperative has to show up in the opening
/// stretch to count.
const PROMPT_OPENING_SCAN_CHARS: usize = 200;

const PATTERN_SCAN_MAX_BYTES: usize = 5000;

/// Longer than this is a document, not a token; bucketing prose by character
/// makeup would only add noise.
const COMPOSITION_MAX_BYTES: usize = 1000;

/// Shortest content worth bucketing — one or two characters is never a token.
const COMPOSITION_MIN_CHARS: usize = 3;

/// A pasted path is short. Anything longer is a document that happens to contain
/// one, and matching it would tag the document.
const FOLDER_PATH_MAX_CHARS: usize = 1024;

/// First segment of a POSIX-style absolute path that counts as a real location.
/// A bare "/api/v1/users" is a web route far more often than a folder, so an
/// unknown root stays untagged — a filter full of false positives is worse than
/// a filter that misses an exotic mount point.
const POSIX_ROOTS: &[&str] = &[
    "home",
    "Users",
    "usr",
    "etc",
    "var",
    "opt",
    "tmp",
    "mnt",
    "media",
    "srv",
    "root",
    "Volumes",
    "private",
    "Applications",
    "Library",
    "workspace",
    "data",
];

pub fn is_official_tag(name: &str) -> bool {
    name == "sensitive" || name == "密码" || is_system_tag(name)
}

/// Tags the classifier owns at runtime (category + composition), as opposed to
/// tags the user created. System tags are seeded at migration time, protected
/// from rename/delete, and dropped again when the rules stop producing them.
pub fn is_system_tag(name: &str) -> bool {
    OFFICIAL_AUTO_TAGS
        .iter()
        .chain(COMPOSITION_TAGS.iter())
        .chain(SHAPE_TAGS.iter())
        .any(|t| t.eq_ignore_ascii_case(name))
}

fn cloud_drive_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?ix)(
                pan\.baidu\.com
              | aliyundrive\.com
              | alipan\.com
              | pan\.quark\.cn
              | quark\.cn
              | 123pan\.com
              | 123684\.com
              | 123865\.com
              | 123912\.com
              | lanzou
              | lanzn\.com
              | lanpv\.com
              | lanzv\.com
              | lanpw\.com
              | weiyun\.com
              | caiyun\.139\.com
              | cloud\.189\.cn
              | 115\.com
              | 115cdn\.com
              | anxia\.com
              | pan\.xunlei\.com
              | drive\.uc\.cn
              | cowtransfer\.com
              | wenshushu\.cn
              | mega\.nz
              | mediafire\.com
              | wetransfer\.com
              | drive\.google\.com
              | 1drv\.ms
              | onedrive\.live\.com
            )",
        )
        .unwrap()
    })
}

fn phone_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // Explicit non-digit boundaries instead of \b: CJK chars are Unicode
        // word chars, so \b fails between them and digits ("电话是138...").
        // Supported: 中国大陆 1[3-9]xxxxxxxxx（可带 +86 前缀）；香港/英国号码
        // 必须带 +852/852、+44/0 前缀。裸的 8 位/10 位数字串一律不识别——
        // 订单号、UUID 片段、短验证码的误报率太高。
        Regex::new(
            r"(?x)(?:\A|\D)(
                (?:\+?86[-\s]?)?1[3-9]\d[-\s]?\d{4}[-\s]?\d{4}
              | (?:\+?852[-\s]?)[234569]\d{3}[-\s]?\d{4}
              | (?:\+?44[-\s]?|0)7\d{3}[-\s]?\d{3}[-\s]?\d{3}
            )(?:\z|\D)",
        )
        .unwrap()
    })
}

fn email_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[a-zA-Z0-9._%+-]+@[a-zA-Z0-9.-]+\.[a-zA-Z]{2,}").unwrap())
}

fn api_key_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // ASCII-only keeps the compiled program small (\w in Unicode mode is huge).
        Regex::new(
            r#"(?ix-u)\b(?:
                (?:sk|pk|rk)-[\w\-]{20,}
              | ghp_[\w]{20,}
              | gho_[\w]{20,}
              | github_pat_[\w]{20,}
              | AIza[\w\-]{20,}
              | AKIA[\w]{16,}
              | ASIA[\w]{16,}
              | ya29\.[\w\-]{20,}
              | xox[baprs]-[\w\-]{10,}
              | glpat-[\w\-]{15,}
              | hf_[\w]{20,}
              | r8_[\w]{20,}
              | sq0atp-[\w\-]{20,}
              | sq0csp-[\w\-]{20,}
              | shpat_[\w]{20,}
              | dop_v1_[\w]{20,}
              | Bearer\s+[\w\-.]{20,}
              | (?:api[_-]?key|apikey|access[_-]?key|secret[_-]?key|token)[\s:=]+['"]?[\w\-]{16,}
            )"#,
        )
        .unwrap()
    })
}

/// Bucket a leftover token by character makeup: all ASCII digits → "纯数字",
/// all ASCII letters → "纯字母", both present → "数字字母".
///
/// Anything else (whitespace, punctuation, hyphens, CJK, symbols) returns None:
/// the point is a *pure* token, and a mixed blob is better left untagged than
/// misfiled — prose and UUIDs would otherwise flood these buckets.
fn classify_composition_tag(trimmed: &str) -> Option<&'static str> {
    if trimmed.len() > COMPOSITION_MAX_BYTES {
        return None;
    }

    let mut chars = 0usize;
    let mut digits = 0usize;
    let mut letters = 0usize;
    for ch in trimmed.chars() {
        chars += 1;
        if ch.is_ascii_digit() {
            digits += 1;
        } else if ch.is_ascii_alphabetic() {
            letters += 1;
        } else {
            return None;
        }
    }

    if chars < COMPOSITION_MIN_CHARS {
        return None;
    }

    match (digits > 0, letters > 0) {
        (true, false) => Some("纯数字"),
        (false, true) => Some("纯字母"),
        (true, true) => Some("数字字母"),
        (false, false) => None,
    }
}

fn prompt_self_reference_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // Wording that only shows up when someone is addressing a model:
        // a role assignment, or the word "prompt" itself.
        Regex::new(
            r"(?ix)(
                提示词
              | system\s*prompt
              | prompt\s*(?:template|模板)
              | 角色扮演
              | 你的人设
              | 你是(?:一|个|位)
              | 你的(?:任务|角色|身份|目标)
              | 作为一名
              | 作为一个
              | you\s+are\s+(?:a|an|the|my|an?\s+expert)\b
              | act\s+as\s+(?:a|an|the|my)\b
            )",
        )
        .unwrap()
    })
}

fn prompt_instruction_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // Imperative phrasing: what someone *asks for*, in Chinese and English.
        // Deliberately excludes 要求/规则 — those are section labels (structure),
        // and counting them twice would flag every spec document.
        Regex::new(
            r"(?ix)(
                请(?:你|帮我)?|麻烦(?:你)?|帮我|帮忙|需要你|你将|你现在
              | 扮演|模拟|假设|生成|撰写|起草|扩写|续写|润色|改写|重写|翻译
              | 写一(?:篇|份|个|段|条)|总结(?:一下)?|概括|归纳|提炼
              | 解释(?:一下)?|分析(?:一下)?|列出|列举|输出|返回|给出|整理
              | 评估|对比|检查|优化|拆解|分点|分条
              | 不要|别用|必须|务必|注意
              | \b(?:please|write|summari[sz]e|translate|rewrite|explain|list|output
                 |return|generate|analys[ei]|respond|reply|do not|don't|must|should
                 |step[- ]by[- ]step|make sure)\b
            )",
        )
        .unwrap()
    })
}

fn prompt_structure_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // Layout of a prompt: markdown headings, bullet/numbered lines, and
        // labelled sections (角色：/ 任务：/ 输出格式：/ Role: / Format: ...).
        Regex::new(
            r"(?ixm)(
                ^\s*\#{1,4}\s
              | ^\s*[-*•·]\s
              | ^\s*\d{1,2}[.、)）]\s?
              | (?:角色|身份|任务|目标|背景|要求|约束|规则|输出格式|格式|示例|例子|步骤|流程|注意事项|风格|语气
                 |context|role|task|goal|requirement|instruction|constraint|format|example|rule|steps?)
                \s*[:：]
            )",
        )
        .unwrap()
    })
}

/// Share of CJK characters and whitespace: prose has one or the other, while
/// base64 blobs, hashes and minified JSON have neither.
fn has_prose(text: &str, total: usize) -> bool {
    let mut cjk = 0usize;
    let mut spaces = 0usize;
    // Once either threshold is reached, the remaining text cannot change it.
    let min_cjk = total.div_ceil(25);
    let min_spaces = (2 * total).div_ceil(25);
    for ch in text.chars() {
        if ('\u{3400}'..='\u{9fff}').contains(&ch) || ('\u{f900}'..='\u{faff}').contains(&ch) {
            cjk += 1;
            if cjk >= min_cjk {
                return true;
            }
        } else if ch.is_whitespace() {
            spaces += 1;
            if spaces >= min_spaces {
                return true;
            }
        }
    }
    false
}

/// Long *text*: enough characters that the entry is a document rather than a
/// one-liner, and written as prose rather than a single opaque token.
fn is_long_text(trimmed: &str, content_type: &str, total: usize) -> bool {
    matches!(content_type, "text" | "rich_text" | "code")
        && total >= LONG_TEXT_MIN_CHARS
        && has_prose(trimmed, total)
}

/// Longest run of emoji still tagged as an emoji entry. A page of decorative
/// glyphs is a design asset, not something pasted to be reused as emoji.
const EMOJI_MAX_CHARS: usize = 200;

/// Longest kaomoji still tagged as an emoji entry. A face is a handful of
/// glyphs; anything longer is ASCII art or a diagram and belongs in no bucket.
const KAOMOJI_MAX_CHARS: usize = 32;

/// Blocks whose default presentation is already a picture: 😀 🚀 🫠 and every
/// flag. Deliberately range-based — enumerating every code point would need a
/// Unicode table that ages badly, while these blocks cover the whole modern set.
///
/// ⬅ ⬆ ⬇ (U+2B05–2B07) are the exception: Unicode ships them as text and every
/// other arrow needs U+FE0F, so a bare "⬆" pasted as layout stays untagged while
/// "⬆️" is an emoji.
fn is_emoji_pictograph(ch: char) -> bool {
    let c = ch as u32;
    if (0x1F000..=0x1FAFF).contains(&c) {
        // emoticons, pictographs, transport, supplemental, extended-A, flags,
        // playing cards, mahjong, enclosed alphanumerics
        return true;
    }
    if (0x2B00..=0x2BFF).contains(&c) {
        // misc symbols and arrows (⭐ ⬛ ⬜ ⭕ ⬆️)
        return !(0x2B05..=0x2B07).contains(&c);
    }
    is_default_emoji(ch)
}

/// Symbols that draw a picture without U+FE0F — the Unicode
/// `Emoji_Presentation=Yes` set, plus the handful every platform already paints
/// in colour (☀ ☕ ✈ ✔ ❤). Without this, "✅" — the most-pasted check mark there
/// is — would need a variation selector that nobody types.
///
/// Everything else in the symbol blocks still needs U+FE0F, so "★☆", "→→→" and
/// "■■■" stay punctuation rather than turning into emoji.
fn is_default_emoji(ch: char) -> bool {
    matches!(ch as u32,
        0x231A | 0x231B | 0x23E9..=0x23EC | 0x23F0 | 0x23F3 | 0x23F8..=0x23FA
        | 0x25AA | 0x25AB | 0x25B6 | 0x25C0 | 0x25FB..=0x25FE
        | 0x2600..=0x2604 | 0x260E | 0x2611 | 0x2614 | 0x2615 | 0x2618 | 0x261D
        | 0x2620 | 0x2622 | 0x2623 | 0x2626 | 0x262A | 0x262E | 0x262F
        | 0x2638..=0x263A | 0x2640 | 0x2642 | 0x2648..=0x2653 | 0x265F
        | 0x2660 | 0x2663 | 0x2665 | 0x2666 | 0x2668 | 0x267B | 0x267E | 0x267F
        | 0x2692..=0x2697 | 0x2699 | 0x269B | 0x269C
        | 0x26A0 | 0x26A1 | 0x26A7 | 0x26AA | 0x26AB | 0x26B0 | 0x26B1
        | 0x26BD | 0x26BE | 0x26C4 | 0x26C5 | 0x26C8 | 0x26CE | 0x26CF | 0x26D1
        | 0x26D3 | 0x26D4 | 0x26E9 | 0x26EA | 0x26F0..=0x26F5 | 0x26F7..=0x26FA | 0x26FD
        | 0x2702 | 0x2705 | 0x2708..=0x270D | 0x270F | 0x2712 | 0x2714 | 0x2716
        | 0x271D | 0x2721 | 0x2728 | 0x2733 | 0x2734 | 0x2744 | 0x2747
        | 0x274C | 0x274E | 0x2753..=0x2755 | 0x2757 | 0x2763 | 0x2764
        | 0x2795..=0x2797 | 0x27A1 | 0x27B0 | 0x27BF
    )
}

/// Blocks that default to *text* and only render as a picture with U+FE0F:
/// "⚠️", "↔️", "⏯", "™️", "Ⓜ️", "⬆️". A bare "→" or "■" is layout punctuation,
/// not emoji, so these only count inside an explicit emoji presentation.
fn is_text_default_emoji(ch: char) -> bool {
    matches!(ch as u32,
        0x2600..=0x27BF     // misc symbols + dingbats (☀ ✅ ✈)
        | 0x2190..=0x21FF   // arrows (↔️ ↕️)
        | 0x2300..=0x23FF   // ⌚ ⏰ ⏳ ⏯
        | 0x24C2            // Ⓜ
        | 0x25A0..=0x25FF   // geometric shapes (▶ ■ ◼)
        | 0x2900..=0x297F   // supplemental arrows (⤴ ⤵)
        | 0x2B05..=0x2B07   // ⬅ ⬆ ⬇
        | 0x00A9 | 0x00AE | 0x203C | 0x2049 | 0x2122 | 0x2139
        | 0x3030 | 0x303D | 0x3297 | 0x3299
    )
}

/// Zero-width joiner, variation selectors, the combining keycap and the tag
/// characters that spell subdivision flags (🏴󠁧󠁢󠁳󠁣󠁴󠁿): glue, never content.
fn is_emoji_joiner(ch: char) -> bool {
    matches!(ch as u32,
        0x200D              // zero-width joiner (👨‍👩‍👧‍👦, 🧑‍🚀)
        | 0xFE00..=0xFE0F   // variation selectors VS1–VS16 (❤️, 😀︎)
        | 0x20E3            // combining enclosing keycap (1️⃣)
        | 0xE0020..=0xE007F // tag characters (🏴󠁧󠁢󠁳󠁣󠁴󠁿 🏴󠁧󠁢󠁷󠁬󠁳󠁿)
    )
}

/// Emoji-only content: after dropping whitespace, every character is a picture,
/// a joiner, or part of a keycap sequence — and at least one picture is present.
///
/// "🎉 新年快乐 🎉" stays untagged on purpose: that is a sentence with
/// decoration, and bucketing it as emoji would bury the real emoji pastes.
fn is_emoji_only(trimmed: &str, content_type: &str) -> bool {
    if !matches!(content_type, "text" | "rich_text") {
        return false;
    }
    // Stop at the first non-emoji or the size cap. A selector belongs to
    // its own base, never to every arrow or digit elsewhere in the string.
    let mut chars = trimmed.chars().filter(|c| !c.is_whitespace()).peekable();
    let mut count = 0;
    let mut picture = false;
    while let Some(ch) = chars.next() {
        count += 1;
        if count > EMOJI_MAX_CHARS {
            return false;
        }
        if ch.is_ascii_digit() || matches!(ch, '#' | '*') {
            if chars.next_if_eq(&'\u{FE0F}').is_some() {
                count += 1;
            }
            count += 1;
            if count > EMOJI_MAX_CHARS || chars.next() != Some('\u{20E3}') {
                return false;
            }
        } else if is_emoji_joiner(ch) {
            if !picture || ch == '\u{20E3}' {
                return false;
            }
            continue;
        } else if !is_emoji_pictograph(ch)
            && !(is_text_default_emoji(ch) && chars.peek() == Some(&'\u{FE0F}'))
        {
            return false;
        }
        picture = true;
    }
    picture
}

/// Characters a kaomoji is built from: brackets, punctuation, kana, Hangul
/// jamo, Thai/Arabic/Hebrew marks, box drawing, geometric shapes, math and
/// arrows — everything a face is drawn with, and nothing a sentence is written
/// with. Latin letters, ASCII digits, full-width alphanumerics and CJK
/// ideographs are rejected outright, which is what keeps "(a)", "（1）" and
/// "【重要】" out of the bucket.
fn is_kaomoji_char(ch: char) -> bool {
    if ch.is_ascii_alphanumeric() {
        return false;
    }
    matches!(ch as u32,
        0x0021..=0x002F | 0x003A..=0x0040 | 0x005B..=0x0060 | 0x007B..=0x007E // ASCII punctuation
        | 0x00A1..=0x00BF | 0x00D7 | 0x00F7          // ¯ ° ´ × ÷
        | 0x0300..=0x036F                            // combining marks ̀ ́ ̂
        | 0x0370..=0x03FF                            // Greek ω Σ
        | 0x0590..=0x05FF | 0x0600..=0x06FF          // Hebrew / Arabic و
        | 0x0E00..=0x0E7F                            // Thai ๑
        | 0x1100..=0x11FF | 0x3130..=0x318F          // Hangul jamo ㅂ
        | 0x2000..=0x206F                            // general punctuation • ‿ ‥
        | 0x2070..=0x209F                            // super/subscript
        | 0x20A0..=0x20CF                            // currency signs
        | 0x2100..=0x214F                            // letterlike ™ №
        | 0x2190..=0x21FF | 0x2900..=0x297F          // arrows
        | 0x2200..=0x22FF                            // math operators
        | 0x2300..=0x23FF                            // technical ⌒
        | 0x2500..=0x257F                            // box drawing ┻ ━ ╯ ╰
        | 0x25A0..=0x25FF                            // geometric shapes □ ● ▲
        | 0x2600..=0x27BF                            // misc symbols ✧ ♪
        | 0x2B00..=0x2BFF
        | 0x2E00..=0x2E7F                            // supplemental punctuation
        | 0x3000..=0x303F                            // CJK punctuation 、。「」
        | 0x3040..=0x30FF                            // kana ツ ノ ヽ ・
        | 0x31F0..=0x31FF
        | 0xFE10..=0xFE1F | 0xFE30..=0xFE4F          // vertical forms ︵ ︶
        | 0xFF01..=0xFF0F | 0xFF1A..=0xFF20 | 0xFF3B..=0xFF40 | 0xFF5B..=0xFF65 | 0xFFE0..=0xFFE6 // ＜（＾－＾）
        | 0xFF61..=0xFF9F                            // halfwidth katakana ﾉ ﾟ
        | 0x1F000..=0x1FAFF                          // emoji mixed into a face
    )
}

/// Structure a kaomoji cannot do without: the brackets around the face, the
/// arms (¯ ︵ ノ ╯), or the shape the face is drawn on (□ ● ┻). A bare "---" or
/// "***" is punctuation, not a face.
fn has_kaomoji_structure(ch: char) -> bool {
    matches!(ch as u32,
        0x0028 | 0x0029 | 0x005B | 0x005D | 0x007B | 0x007D | 0x003C | 0x003E // ( ) [ ] { } < >
        | 0x005E | 0x0060 | 0x00AF | 0x00B0 | 0x00B4 | 0x2022 | 0x30FB       // ^ ` ¯ ° ´ • ・
        | 0x2500..=0x257F                                                     // box drawing ┻ ━ ╯ ╰
        | 0x25A0..=0x25FF                                                     // □ ● ▲
        | 0xFE35..=0xFE4F                                                     // ︵ ︶
        | 0xFF08 | 0xFF09 | 0xFF3B | 0xFF3D | 0xFF5B | 0xFF5D | 0xFF1C | 0xFF1E // （）【】｛｝＜＞
        | 0xFF61..=0xFF9F                                                     // ﾉ ﾟ
        | 0x3040..=0x30FF                                                     // ノ ヽ ツ
    )
}

/// Kaomoji: a face drawn from punctuation — `＜（＾－＾）＞`, `(╯°□°）╯︵ ┻━┻`,
/// `¯\_(ツ)_/¯`, `(´・ω・`)`. Shares the "emoji" tag with picture emoji: both
/// are expressions someone pasted to reuse, not text to read.
///
/// Every character has to be drawing material and at least one has to be
/// structure, so prose that merely contains a bracket never qualifies.
fn looks_like_kaomoji(trimmed: &str, content_type: &str) -> bool {
    if !matches!(content_type, "text" | "rich_text") {
        return false;
    }
    let mut structure = false;
    let mut has_bracket = false;
    let mut has_feature = false;
    let mut face = false;
    let mut len = 0;
    for ch in trimmed.chars().filter(|c| !c.is_whitespace()) {
        len += 1;
        if len > KAOMOJI_MAX_CHARS || !is_kaomoji_char(ch) {
            return false;
        }
        structure |= has_kaomoji_structure(ch);
        // A geometric separator, empty brackets or plain kana aren't faces.
        if matches!(ch, '(' | ')' | '[' | ']' | '{' | '}' | '（' | '）' | '［' | '］') {
            has_bracket = true;
        } else {
            has_feature = true;
        }
        face |= matches!(ch, '^' | '＾' | '°' | '・' | '•' | 'ω' | '¯' | '￣'
            | '´' | '｀' | '▽' | '∀' | '◕' | '；' | '≧' | '≦' | '╯' | '╰');
    }
    len >= 2 && structure && (face || (has_bracket && has_feature) || trimmed == "＞＜")
}

/// Heuristic: does this read like a prompt written *for* a model?
///
/// Precision beats recall here — a wrong "AI提示词" on every requirements doc
/// makes the filter useless — so a single polite word is never enough: the text
/// needs a role assignment, or an ask in its opening stretch followed by several
/// imperative verbs, or imperative verbs plus the section/bullet layout that
/// prompts tend to have. Answers and docs say 请/不要 halfway down the page.
fn looks_like_ai_prompt(trimmed: &str, content_type: &str, total: usize) -> bool {
    if !matches!(content_type, "text" | "rich_text") {
        return false;
    }
    if !(PROMPT_MIN_CHARS..=PROMPT_MAX_CHARS).contains(&total) {
        return false;
    }
    let prefix = |n| trimmed.char_indices().nth(n).map_or(trimmed, |(i, _)| &trimmed[..i]);
    let sample = prefix(PROMPT_SCAN_MAX_CHARS);
    if prompt_self_reference_re().is_match(sample) {
        return true;
    }
    if !prompt_instruction_re().is_match(prefix(PROMPT_OPENING_SCAN_CHARS)) {
        return false;
    }
    let instructions = prompt_instruction_re().find_iter(sample).take(4).count();
    match instructions {
        0 => false,
        1 => prompt_structure_re().find_iter(sample).nth(1).is_some(),
        2 | 3 => prompt_structure_re().is_match(sample),
        _ => true,
    }
}

/// Characters that never appear in a Windows path (the shell reserves them),
/// plus ':' past the drive prefix — only prose writes "C:\notes: see below".
fn has_reserved_windows_char(text: &str) -> bool {
    text.chars()
        .any(|c| matches!(c, '<' | '>' | '"' | '|' | '?' | '*' | ':'))
}

/// "C:\Users\me\Desktop", "D:/code/app". A bare drive root ("C:\") is a
/// volume, not a folder address worth grouping.
fn windows_absolute(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() < 4 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' {
        return false;
    }
    if bytes[2] != b'\\' && bytes[2] != b'/' {
        return false;
    }
    let rest = &text[3..];
    if has_reserved_windows_char(rest) {
        return false;
    }
    // Needs a name after the separator: "C:\" alone is not a folder address.
    rest.chars().any(|c| c != '\\' && c != '/')
}

/// "\\nas\share\docs" (and its forward-slash spelling): a host plus a share,
/// which is what separates a network address from prose starting with a slash.
fn unc_absolute(text: &str) -> bool {
    let rest = match text.strip_prefix(r"\\").or_else(|| text.strip_prefix("//")) {
        Some(rest) => rest,
        None => return false,
    };
    let mut segments = rest.split(|c: char| c == '\\' || c == '/');
    let host = segments.next().unwrap_or("");
    let share = segments.next().unwrap_or("");
    !host.is_empty()
        && !share.is_empty()
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '$'))
        && !has_reserved_windows_char(rest)
}

/// "~/dotfiles/nvim", "/home/me/project/src". Only a root from POSIX_ROOTS is
/// accepted: a web route ("/api/v1/users") is spelled exactly like a folder, so
/// an unknown root stays untagged rather than filling the filter with routes.
fn posix_absolute(text: &str) -> bool {
    let rest = if let Some(rest) = text.strip_prefix("~/") {
        rest
    } else if text.starts_with("//") {
        // A UNC path, handled by unc_absolute.
        return false;
    } else {
        match text.strip_prefix('/') {
            Some(rest) => {
                let root = rest.split('/').next().unwrap_or("");
                if !POSIX_ROOTS.iter().any(|r| r.eq_ignore_ascii_case(root)) {
                    return false;
                }
                rest
            }
            None => return false,
        }
    };
    !rest.is_empty()
        && !rest.chars().any(|c| {
            c.is_whitespace() || matches!(c, '<' | '>' | '"' | '|' | '?' | '*' | '\\' | ':')
        })
}

/// Is the whole entry a pasted folder address?
///
/// Explored via Explorer's "copy as path", a terminal pwd, or a dev tool that
/// prints a directory. Judged on the entire trimmed content, never on a path
/// inside a paragraph: a document that merely mentions one is a document.
fn looks_like_folder_path(text: &str, total: usize) -> bool {
    if total > FOLDER_PATH_MAX_CHARS {
        return false;
    }
    // One line, no tabs: a break means prose, a log, or a list of locations.
    if text.chars().any(|c| c == '\n' || c == '\r' || c == '\t') {
        return false;
    }
    // A scheme makes it a link, not a local folder — "file:///D:/x" included,
    // since the 网站/网盘 buckets own those.
    if text.contains("://") || text.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("file:")) {
        return false;
    }
    windows_absolute(text) || unc_absolute(text) || posix_absolute(text)
}

fn shape_tags(trimmed: &str, content_type: &str) -> Vec<&'static str> {
    let mut tags = Vec::new();
    let total = trimmed.chars().count();
    if is_long_text(trimmed, content_type, total) {
        tags.push("长文本");
    }
    if looks_like_ai_prompt(trimmed, content_type, total) {
        tags.push("AI提示词");
    }
    if looks_like_folder_path(trimmed, total) {
        tags.push("文件夹地址");
    }
    if is_emoji_only(trimmed, content_type) || looks_like_kaomoji(trimmed, content_type) {
        tags.push("emoji");
    }
    tags
}

/// Inspect clipboard content and return the official tags it should carry:
/// at most one category tag (by `CATEGORY_PRIORITY`) plus "sensitive".
/// `content_type` is the entry's detected type ("url", "text", "code", ...).
///
/// When no category tag matches, the entry falls back to at most one
/// composition tag (see `classify_composition_tag`) — the two groups are
/// disjoint by design.
///
/// Shape tags ("长文本" / "AI提示词" / "文件夹地址" / "emoji", see `SHAPE_TAGS`)
/// are independent of those buckets and stack on top of them.
pub fn classify_auto_tags(content: &str, content_type: &str) -> Vec<String> {
    let trimmed = content.trim();
    if trimmed.is_empty() || trimmed.starts_with("data:") {
        return Vec::new();
    }

    let mut candidates: Vec<&'static str> = Vec::new();

    // "网站" is reserved for URL-typed entries that are not cloud drive shares;
    // cloud drive links take priority so the two groups stay disjoint. A cloud
    // drive link inside plain text still counts as 网盘.
    if cloud_drive_re().is_match(trimmed) {
        candidates.push("网盘");
    } else if content_type == "url" {
        candidates.push("网站");
    }

    // Pattern-based tags are too noisy on long documents; only scan short text.
    if trimmed.len() <= PATTERN_SCAN_MAX_BYTES {
        if phone_re().is_match(trimmed) {
            candidates.push("手机号");
        }
        if email_re().is_match(trimmed) {
            candidates.push("邮箱");
        }
        if api_key_re().is_match(trimmed) {
            candidates.push("apikey");
        }
    }

    let mut tags: Vec<String> = Vec::new();
    if let Some(category) = CATEGORY_PRIORITY
        .iter()
        .find(|c| candidates.iter().any(|x| x == *c))
    {
        tags.push(category.to_string());
        tags.push("sensitive".to_string());
    } else if let Some(composition) = classify_composition_tag(trimmed) {
        // Unrecognized content: group it by character makeup instead of leaving
        // it tagless. Not "sensitive" — nothing secret is implied by "纯数字".
        tags.push(composition.to_string());
    }

    // Shape tags stack on top of the bucket above: a long document can also read
    // like a prompt, and a long document that happens to contain a phone number
    // keeps its category tag too. Still never "sensitive" by itself.
    for shape in shape_tags(trimmed, content_type) {
        if !tags.iter().any(|existing| existing == shape) {
            tags.push(shape.to_string());
        }
    }
    tags
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(content: &str, content_type: &str) -> Vec<String> {
        classify_auto_tags(content, content_type)
    }

    #[test]
    fn classifies_plain_url_as_website() {
        assert_eq!(
            tags("https://www.example.com/page?id=1", "url"),
            vec!["网站", "sensitive"]
        );
        assert_eq!(tags("www.example.com", "url"), vec!["网站", "sensitive"]);
    }

    #[test]
    fn classifies_cloud_drive_links() {
        assert_eq!(
            tags("https://pan.baidu.com/s/1abc?pwd=xyz", "url"),
            vec!["网盘", "sensitive"]
        );
        assert_eq!(
            tags("https://www.alipan.com/s/xyz", "url"),
            vec!["网盘", "sensitive"]
        );
        assert_eq!(
            tags("https://pan.quark.cn/s/abc123", "url"),
            vec!["网盘", "sensitive"]
        );
        // Cloud drive wins over website even inside plain text.
        assert_eq!(
            tags("链接 https://pan.baidu.com/s/1abc 提取码 abcd", "text"),
            vec!["网盘", "sensitive"]
        );
    }

    #[test]
    fn classifies_phone_numbers() {
        // 中国大陆（裸号或带 +86 前缀）
        assert_eq!(tags("19175988337", "text"), vec!["手机号", "sensitive"]);
        assert_eq!(tags("+86 158-3168-0345", "text"), vec!["手机号", "sensitive"]);
        assert_eq!(
            tags("电话是13653264630谢谢", "text"),
            vec!["手机号", "sensitive"]
        );
        // 香港：必须带 852/+852 前缀
        assert_eq!(tags("+852 6123 4567", "text"), vec!["手机号", "sensitive"]);
        assert_eq!(tags("852-21234567", "text"), vec!["手机号", "sensitive"]);
        // 英国：必须带 0 或 +44 前缀
        assert_eq!(tags("07123456789", "text"), vec!["手机号", "sensitive"]);
        assert_eq!(tags("07123 456789", "text"), vec!["手机号", "sensitive"]);
        assert_eq!(tags("+44 7123 456789", "text"), vec!["手机号", "sensitive"]);
        assert_eq!(tags("+447123456789", "text"), vec!["手机号", "sensitive"]);
    }

    #[test]
    fn rejects_phone_false_positives() {
        // Pure digit strings are NOT phones — they may still fall into the
        // "纯数字" composition bucket, so assert on the phone tag only.
        let no_phone = |content: &str| {
            let result = tags(content, "text");
            assert!(
                !result.iter().any(|t| t == "手机号"),
                "unexpected 手机号 for {:?}: {:?}",
                content,
                result
            );
            result
        };
        // 港/英裸号不再识别：8 位/10 位数字串误报率过高
        assert!(no_phone("61234567").iter().all(|t| t == "纯数字"));
        assert!(no_phone("9123-4567").is_empty());
        assert!(no_phone("7856215531").iter().all(|t| t == "纯数字"));
        assert!(no_phone("7935847389").iter().all(|t| t == "纯数字"));
        // 10 位 QQ 号、400 热线、12 位座机
        assert!(no_phone("2533450096").iter().all(|t| t == "纯数字"));
        assert!(no_phone("4001234567").iter().all(|t| t == "纯数字"));
        assert!(no_phone("075512345678").iter().all(|t| t == "纯数字"));
        // UUID 与应用协议串里的数字片段（带连字符/空格，不进纯数字桶）
        assert!(no_phone("43712110-1a06-42e0-a44c-a2d65fd9d673").is_empty());
        assert!(no_phone("ms-a0de3abd-7c70-4138-9266-1d96bf3d6781").is_empty());
        assert!(no_phone(
            "start \"\" \"quicker:runaction:43712110-1a06-42e0-a44c-a2d65fd9d673\"\"",
        )
        .is_empty());
        assert!(no_phone("61419745").iter().all(|t| t == "纯数字"));
        assert!(no_phone("95581594").iter().all(|t| t == "纯数字"));
    }

    #[test]
    fn buckets_unrecognized_tokens_by_composition() {
        // 全数字 / 全字母 / 数字字母交叉：未识别内容的三类分组
        assert_eq!(tags("61419745", "text"), vec!["纯数字"]);
        assert_eq!(tags("1024", "text"), vec!["纯数字"]);
        assert_eq!(tags("abcdef", "text"), vec!["纯字母"]);
        assert_eq!(tags("HelloWorld", "text"), vec!["纯字母"]);
        assert_eq!(tags("a1B2c3", "text"), vec!["数字字母"]);
        assert_eq!(tags("INV20261009X", "text"), vec!["数字字母"]);

        // 组合标签不带 sensitive：它们只分组，不触发加密
        assert!(!tags("a1B2c3", "text").iter().any(|t| t == "sensitive"));

        // 含空格/标点/中文/短串的都不归桶
        assert!(tags("hello world", "text").is_empty());
        assert!(tags("2026-10-09", "text").is_empty());
        assert!(tags("中文abc", "text").is_empty());
        assert!(tags("ab", "text").is_empty());
        assert!(tags("1", "text").is_empty());

        // 分类标签优先，二者互斥
        assert_eq!(
            tags("2533450096@qq.com", "text"),
            vec!["邮箱", "sensitive"]
        );
        assert_eq!(tags("19175988337", "text"), vec!["手机号", "sensitive"]);
        assert_eq!(
            tags("https://www.example.com/a1B2", "url"),
            vec!["网站", "sensitive"]
        );
    }

    #[test]
    fn classifies_emails() {
        assert_eq!(
            tags("2533450096@qq.com", "text"),
            vec!["邮箱", "sensitive"]
        );
        assert_eq!(tags("foo.bar@gmail.com", "text"), vec!["邮箱", "sensitive"]);
    }

    #[test]
    fn classifies_api_keys() {
        assert_eq!(
            tags("sk-ea688c9e635e459d94db5efdcdf89d65", "text"),
            vec!["apikey", "sensitive"]
        );
        assert_eq!(
            tags("sk-or-v1-2f39e365b340f6fa1f884e554e4cb6013d995d776cd87e85b75be8f3d3dfeca", "text"),
            vec!["apikey", "sensitive"]
        );
        assert_eq!(
            tags("ghp_0123456789abcdefghijklmnopqrstuvwxyz", "text"),
            vec!["apikey", "sensitive"]
        );
        assert_eq!(
            tags("api_key: 0123456789abcdef0123", "text"),
            vec!["apikey", "sensitive"]
        );
    }

    #[test]
    fn skips_images_and_empty_content() {
        assert!(tags("data:image/png;base64,AAAA", "image").is_empty());
        assert!(tags("   ", "text").is_empty());
    }

    #[test]
    fn at_most_one_category_tag_and_sensitive_superset() {
        // Mixed phone + email content gets exactly one category tag (priority),
        // and "sensitive" always accompanies it.
        let result = tags("联系 2533450096@qq.com 或拨打 13800138000", "text");
        assert_eq!(result, vec!["手机号", "sensitive"]);
    }

    #[test]
    fn tags_long_prose_as_long_text() {
        let para = "今天下午把剪贴板历史从头翻了一遍，重复的内容比预想的多得多，\n".repeat(10);
        let result = tags(&para, "text");
        assert!(result.contains(&"长文本".to_string()), "{:?}", result);
        // 只分组，不加密
        assert!(!result.iter().any(|t| t == "sensitive"));

        // 长但不是文本：base64/哈希这类密串、超长 URL 都不算长文本
        let blob = "aGVsbG8xMjM0NTY3ODkw".repeat(30);
        assert!(!tags(&blob, "text").iter().any(|t| t == "长文本"));
        let url = format!("https://example.com/{}", "a".repeat(300));
        assert!(!tags(&url, "url").iter().any(|t| t == "长文本"));

        // 不到 200 字的普通句子不进这个桶
        assert!(tags("hello world", "text").is_empty());
    }

    #[test]
    fn detects_ai_prompts() {
        // 角色设定：自指直接命中
        let role_prompt = "你是一名资深前端工程师。\n\n请审查下面的 React 组件，只指出会导致线上问题的地方。\n\n要求：\n- 按严重程度排序\n- 每条给出修改后的代码\n\n输出格式：Markdown 表格。";
        assert!(tags(role_prompt, "text").contains(&"AI提示词".to_string()));

        // 没有角色设定，但指令密集
        let task_prompt = "请帮我写一份本周的工作周报，总结本周完成的需求和进展，列出遇到的风险点，给出下周计划，语气正式一些，不要用第一人称。";
        assert!(tags(task_prompt, "text").contains(&"AI提示词".to_string()));

        // 说明文/回答式内容：指令词只出现在中后段，开头没有"请求"，不算提示词
        let filler = "这段内容用于占位，不包含任何指令。".repeat(12);
        let late_ask = format!("{}\n请帮我总结并列出要点，不要遗漏，必须给出结论。", filler);
        assert!(late_ask.chars().count() > 200);
        assert!(
            !tags(&late_ask, "text").iter().any(|t| t == "AI提示词"),
            "{:?}",
            tags(&late_ask, "text")
        );

        // 日常邮件/说明不是提示词
        let mail = "麻烦你确认一下附件里的金额是否正确，另外把上周的数据重新整理一遍，我们明天开会要用，谢谢。";
        assert!(!tags(mail, "text").iter().any(|t| t == "AI提示词"), "{:?}", tags(mail, "text"));

        let notes = "会议纪要：今天讨论了三件事，第一是排期，第二是人力，第三是上线时间。\n".repeat(4);
        assert!(!tags(&notes, "text").iter().any(|t| t == "AI提示词"));

        // 整页粘贴（论坛/文档）远超提示词长度上限，指令再密也不算
        let page_dump = "请帮我整理这段内容，列成要点，不要遗漏。\n".repeat(700);
        assert!(page_dump.chars().count() > 12_000);
        assert!(!tags(&page_dump, "text").iter().any(|t| t == "AI提示词"));

        // 代码不参与提示词判定
        let code = "请帮我写一份周报，总结本周进展，列出风险，给出下周计划，不要用第一人称。\n".repeat(3);
        assert!(tags(&code, "text").contains(&"AI提示词".to_string()));
        assert!(!tags(&code, "code").iter().any(|t| t == "AI提示词"));
    }

    #[test]
    fn classifies_folder_addresses() {
        // Windows 盘符路径：Explorer「复制文件地址」出来的形态
        assert_eq!(tags(r"C:\Users\me\Desktop\tiez", "text"), vec!["文件夹地址"]);
        assert_eq!(tags("D:/code/app", "text"), vec!["文件夹地址"]);
        assert_eq!(
            tags(r"D:\Projects\clipboard-app\src-tauri", "text"),
            vec!["文件夹地址"]
        );

        // 带空格、带中文的目录名同样成立
        assert_eq!(tags(r"C:\Program Files\Notepad++", "text"), vec!["文件夹地址"]);
        assert_eq!(tags(r"D:\我的 项目", "text"), vec!["文件夹地址"]);

        // UNC 共享：反斜杠和正斜杠两种写法
        assert_eq!(tags(r"\\nas\share\docs", "text"), vec!["文件夹地址"]);
        assert_eq!(tags("//nas/share/docs", "text"), vec!["文件夹地址"]);

        // POSIX 绝对路径与家目录
        assert_eq!(tags("/home/me/project/src", "text"), vec!["文件夹地址"]);
        assert_eq!(tags("~/dotfiles/nvim", "text"), vec!["文件夹地址"]);
        assert_eq!(tags("/Volumes/Data/work", "text"), vec!["文件夹地址"]);

        // 只分组，不加密：路径不是密钥
        assert!(!tags(r"C:\Users\me", "text")
            .iter()
            .any(|t| t == "sensitive"));
    }

    #[test]
    fn rejects_folder_path_lookalikes() {
        let no_folder = |content: &str, content_type: &str| {
            let result = tags(content, content_type);
            assert!(
                !result.iter().any(|t| t == "文件夹地址"),
                "unexpected 文件夹地址 for {:?}: {:?}",
                content,
                result
            );
        };

        // 网页路由和链接不是本地目录
        no_folder("/api/v1/users", "text");
        no_folder("https://example.com/home/me", "url");
        no_folder("file:///D:/code", "text");
        // 段落里提到路径：整条内容不是路径
        no_folder("项目在 D:\\code\\app 目录下，先 npm install 再启动。", "text");
        no_folder("把文件放到 D 盘根目录，然后重启应用。", "text");
        // 多行日志：一行一个路径也不合并成一条路径
        no_folder("C:\\Users\\me\\Desktop\\a.txt\r\nC:\\Users\\me\\Desktop\\b.txt", "text");
        // 盘符根与相对路径
        no_folder("C:\\", "text");
        no_folder("src-tauri/src", "text");
        no_folder("3/4", "text");
        no_folder("~/", "text");
    }

    #[test]
    fn classifies_emoji_only_content() {
        assert_eq!(tags("😀", "text"), vec!["emoji"]);
        assert_eq!(tags("🎉🎉🎉", "text"), vec!["emoji"]);
        // ZWJ 家庭序列、肤色修饰、旗帜、keycap 都算单个表情
        assert_eq!(tags("👨‍👩‍👧‍👦", "text"), vec!["emoji"]);
        assert_eq!(tags("👍🏽", "text"), vec!["emoji"]);
        assert_eq!(tags("🇨🇳", "text"), vec!["emoji"]);
        assert_eq!(tags("1️⃣", "text"), vec!["emoji"]);
        assert_eq!(tags("1️⃣2️⃣", "text"), vec!["emoji"]);
        assert_eq!(tags("❤️", "text"), vec!["emoji"]);
        // 默认就是彩色呈现的符号：不需要 U+FE0F
        for bare in ["✅", "❌", "✨", "⭐", "☕", "⚡", "✔", "❤", "❗", "➕", "⌚"] {
            assert_eq!(tags(bare, "text"), vec!["emoji"], "{bare}");
        }
        // 空白与换行不参与判定
        assert_eq!(tags("😂 \n 😂", "text"), vec!["emoji"]);
        // 只分组，不加密：表情不是密钥
        assert!(!tags("😀😀", "text").iter().any(|t| t == "sensitive"));
    }

    /// 覆盖度：Unicode 里每一类 emoji 都要能被认出来，别只认黄色笑脸。
    #[test]
    fn covers_the_whole_emoji_set() {
        for e in [
            // 笑脸与情绪
            "😀", "🥹", "🫠", "🫨", "😮‍💨",
            // 手势、职业、牵手（ZWJ 序列 + 肤色）
            "👍🏽", "👩🏽‍💻", "🧑‍🚀", "🧑‍🤝‍🧑",
            // 动物、食物、交通、物品
            "🐶", "🦄", "🪿", "🦩", "🍜", "🧋", "🚀", "🛸", "🎧",
            // 麻将 / 扑克 / 花色
            "🀄", "🃏", "🎴",
            // 符号与状态
            "⭐", "⬛", "⭕", "❗", "✅", "❌",
            // 国旗（区域指示符）
            "🇨🇳", "🇯🇵", "🇺🇳",
            // 带 VS16 的符号、心形火焰、彩虹旗
            "❤️‍🔥", "🏳️‍🌈", "☺️", "Ⓜ️", "⬆️", "⚠️",
            // keycap
            "1️⃣",
        ] {
            assert_eq!(tags(e, "text"), vec!["emoji"], "{e}");
        }

        // 苏格兰旗：🏴 + 7 个 tag 字符，肉眼看不见，必须靠转义写
        let scotland = "\u{1F3F4}\u{E0067}\u{E0062}\u{E0073}\u{E0063}\u{E0074}\u{E007F}";
        assert_eq!(tags(scotland, "text"), vec!["emoji"]);
    }

    #[test]
    fn rejects_emoji_lookalikes() {
        let no_emoji = |content: &str, content_type: &str| {
            let result = tags(content, content_type);
            assert!(
                !result.iter().any(|t| t == "emoji"),
                "unexpected emoji for {:?}: {:?}",
                content,
                result
            );
        };

        // 表情只是装饰，正文才是内容
        no_emoji("🎉 新年快乐 🎉", "text");
        no_emoji("hello 😀", "text");
        no_emoji("好的👌明天见", "text");
        // 代码里的表情不算内容形态
        no_emoji("😀😀", "code");
        // 纯数字仍是「纯数字」，不该顺带进表情桶
        no_emoji("123", "text");
        no_emoji("123️⃣😀", "text");
        no_emoji("→❤️", "text");
        no_emoji("こんにちは", "text");
        no_emoji("[]", "text");
        // 没有 U+FE0F 的文本型符号是排版符号，不是表情
        no_emoji("→→→", "text");
        no_emoji("■■■", "text");
        no_emoji("★☆", "text");
        // ⬅ ⬆ ⬇ 默认文本呈现，裸箭头不算
        no_emoji("⬆", "text");
        no_emoji("⬇⬇", "text");
        no_emoji("Ⓜ", "text");
        // 超长的一页表情是素材，不是可复用表情
        no_emoji(&"😀".repeat(201), "text");
    }

    #[test]
    fn classifies_kaomoji_as_emoji() {
        // 全角颜文字、日式翻桌、 shrug、泰式举手
        for face in [
            "＜（＾－＾）＞",
            "(＾－＾)",
            "(╯°□°）╯︵ ┻━┻",
            "¯\\_(ツ)_/¯",
            "(´・ω・`)",
            "(๑•̀ㅂ•́)و✧",
            "^_^",
            "°□°",
            "＞＜",
        ] {
            assert_eq!(tags(face, "text"), vec!["emoji"], "{face}");
        }
        // 只分组，不加密
        assert!(!tags("(＾－＾)", "text").iter().any(|t| t == "sensitive"));
    }

    #[test]
    fn rejects_kaomoji_lookalikes() {
        let no_emoji = |content: &str, content_type: &str| {
            let result = tags(content, content_type);
            assert!(
                !result.iter().any(|t| t == "emoji"),
                "unexpected emoji for {:?}: {:?}",
                content,
                result
            );
        };

        // 纯标点串：没有脸，也没有手臂
        no_emoji("---", "text");
        no_emoji("***", "text");
        no_emoji("###", "text");
        no_emoji("///", "text");
        // 括号里装的是字，不是表情
        no_emoji("(a)", "text");
        no_emoji("（1）", "text");
        no_emoji("【完】", "text");
        no_emoji("(重要)", "text");
        // 正文里夹一个括号/表情不算
        no_emoji("这个功能(大概)下周上线", "text");
        no_emoji("(＾－＾) 好的", "text");
        // 代码里不参与
        no_emoji("(＾－＾)", "code");
        // 一长串符号是 ASCII art，不是一张脸
        no_emoji(&"(＾－＾)".repeat(8), "text");
    }

    #[test]
    fn official_tag_detection() {
        assert!(is_official_tag("网站"));
        assert!(is_official_tag("apikey"));
        assert!(is_official_tag("sensitive"));
        assert!(is_official_tag("密码"));
        // Composition tags are system-owned too
        assert!(is_official_tag("纯数字"));
        assert!(is_official_tag("纯字母"));
        assert!(is_official_tag("数字字母"));
        assert!(is_system_tag("纯数字"));
        // Shape tags are system-owned too: seeded, protected, and re-derived
        assert!(is_official_tag("长文本"));
        assert!(is_official_tag("AI提示词"));
        assert!(is_official_tag("文件夹地址"));
        assert!(is_official_tag("emoji"));
        assert!(is_system_tag("长文本"));
        assert!(is_system_tag("AI提示词"));
        assert!(is_system_tag("文件夹地址"));
        assert!(is_system_tag("emoji"));
        assert!(!is_system_tag("sensitive"));
        assert!(!is_official_tag("cd"));
    }
}
