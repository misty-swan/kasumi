//! 外部辞書不要の軽量ローマ字→ひらがな変換および Windows 標準日本語アプリ辞書。

/// ASCII ローマ字入力をひらがな文字列へ変換する（訓令式・ヘボン式両対応）。
///
/// 入力途中の末尾子音 1〜3 文字（例: `dentak` → `でんた`, `memoch` → `めも`, `selts` → `せ`）は安全に切り捨てる。
pub fn romaji_to_hiragana(input: &str) -> Option<String> {
    convert_romaji_internal(input, false)
}

/// 単語末尾の単一 `n` を `ん` として確定変換した副候補を返す（例: `fusen` → `Some("ふせん")`）。
///
/// `romaji_to_hiragana(input)` と同一結果になる場合は重複照合を避けるため `None` を返す。
pub fn romaji_to_hiragana_exact_n(input: &str) -> Option<String> {
    let exact = convert_romaji_internal(input, true)?;
    if romaji_to_hiragana(input).as_deref() == Some(exact.as_str()) {
        None
    } else {
        Some(exact)
    }
}

fn convert_romaji_internal(input: &str, finalize_trailing_n: bool) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() || !trimmed.is_ascii() {
        return None;
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphabetic() || matches!(b, b'-' | b'\'' | b' '))
    {
        return None;
    }

    let mut out = String::with_capacity(trimmed.len() * 2);
    for (word_idx, raw_word) in trimmed.split_whitespace().enumerate() {
        if word_idx > 0 && !out.is_empty() {
            out.push(' ');
        }
        let lower = raw_word.to_ascii_lowercase();
        if !convert_word(lower.as_bytes(), &mut out, finalize_trailing_n) {
            return None;
        }
    }

    let trimmed_out = out.trim();
    if !trimmed_out
        .chars()
        .any(|c| ('\u{3041}'..='\u{3096}').contains(&c))
    {
        return None;
    }
    if trimmed_out.len() == out.len() {
        Some(out)
    } else {
        Some(trimmed_out.to_string())
    }
}

fn convert_word(bytes: &[u8], out: &mut String, finalize_trailing_n: bool) -> bool {
    let mut i = 0;
    while i < bytes.len() {
        let rem = &bytes[i..];
        if rem.len() >= 4 && matches!(&rem[..4], b"ltsu" | b"xtsu") {
            out.push('っ');
            i += 4;
            continue;
        }
        if rem.len() >= 3 {
            if let Some(kana) = match_romaji_3(&rem[..3]) {
                out.push_str(kana);
                i += 3;
                continue;
            }
        }
        if rem.len() >= 2 {
            if let Some(kana) = match_romaji_2(&rem[..2]) {
                out.push_str(kana);
                i += 2;
                continue;
            }
            let c1 = rem[0];
            let c2 = rem[1];
            if c1 == b'n' && !matches!(c2, b'a' | b'i' | b'u' | b'e' | b'o' | b'y' | b'n' | b'\'') {
                out.push('ん');
                i += 1;
                continue;
            }
            if c1 == b'm' && matches!(c2, b'b' | b'p' | b'm') {
                out.push('ん');
                i += 1;
                continue;
            }
            if c1 == b't' && rem.len() >= 3 && &rem[1..3] == b"ch" {
                out.push('っ');
                i += 1;
                continue;
            }
            if c1 == c2 && is_sokuon_consonant(c1) {
                out.push('っ');
                i += 1;
                continue;
            }
        }
        if finalize_trailing_n && rem == b"n" {
            out.push('ん');
            return true;
        }
        if let Some(ch) = match_romaji_1(rem[0]) {
            out.push(ch);
            i += 1;
            continue;
        }
        return is_valid_trailing_consonants(rem);
    }
    true
}

fn is_sokuon_consonant(b: u8) -> bool {
    b.is_ascii_lowercase() && !matches!(b, b'a' | b'i' | b'u' | b'e' | b'o' | b'n' | b'm')
}

fn is_valid_trailing_consonants(rem: &[u8]) -> bool {
    match rem {
        [c] => c.is_ascii_lowercase() && !matches!(c, b'a' | b'i' | b'u' | b'e' | b'o'),
        [a, b] => matches!(
            &[*a, *b],
            b"ky" | b"kw" | b"qw" | b"gy" | b"gw" | b"sh" | b"sy" | b"sw" | b"jy" | b"zy"
                | b"ch" | b"ty" | b"cy" | b"ts" | b"th" | b"tw" | b"dy" | b"dh" | b"dw"
                | b"dz" | b"ny" | b"hy" | b"fy" | b"fw" | b"by" | b"py" | b"my" | b"ry"
                | b"vy" | b"wh" | b"ly" | b"lt" | b"lw" | b"xy" | b"xt" | b"xw"
        ),
        [a, b, c] => matches!(&[*a, *b, *c], b"lts" | b"xts" | b"tch"),
        _ => false,
    }
}

fn match_romaji_1(b: u8) -> Option<char> {
    match b {
        b'a' => Some('あ'),
        b'i' => Some('い'),
        b'u' => Some('う'),
        b'e' => Some('え'),
        b'o' => Some('お'),
        b'-' => Some('ー'),
        _ => None,
    }
}

fn vowel_idx(v: u8) -> Option<usize> {
    match v {
        b'a' => Some(0),
        b'i' => Some(1),
        b'u' => Some(2),
        b'e' => Some(3),
        b'o' => Some(4),
        _ => None,
    }
}

fn match_romaji_3(s: &[u8]) -> Option<&'static str> {
    match s {
        b"ltu" | b"xtu" => return Some("っ"),
        b"lwa" | b"xwa" => return Some("ゎ"),
        b"dzu" => return Some("づ"),
        b"kwa" => return Some("くぁ"),
        _ => {}
    }
    let vi = vowel_idx(s[2])?;
    let row: &[&str; 5] = match &s[..2] {
        b"ky" => &["きゃ", "きぃ", "きゅ", "きぇ", "きょ"],
        b"qw" => &["くぁ", "くぃ", "くぅ", "くぇ", "くぉ"],
        b"gy" => &["ぎゃ", "ぎぃ", "ぎゅ", "ぎぇ", "ぎょ"],
        b"gw" => &["ぐぁ", "ぐぃ", "ぐぅ", "ぐぇ", "ぐぉ"],
        b"sh" => &["しゃ", "し", "しゅ", "しぇ", "しょ"],
        b"sy" => &["しゃ", "しぃ", "しゅ", "しぇ", "しょ"],
        b"sw" => &["すぁ", "すぃ", "すぅ", "すぇ", "すぉ"],
        b"jy" | b"zy" => &["じゃ", "じぃ", "じゅ", "じぇ", "じょ"],
        b"ch" => &["ちゃ", "ち", "ちゅ", "ちぇ", "ちょ"],
        b"ty" | b"cy" => &["ちゃ", "ちぃ", "ちゅ", "ちぇ", "ちょ"],
        b"ts" => &["つぁ", "つぃ", "つ", "つぇ", "つぉ"],
        b"th" => &["てゃ", "てぃ", "てゅ", "てぇ", "てょ"],
        b"tw" => &["とぁ", "とぃ", "とぅ", "とぇ", "とぉ"],
        b"dy" => &["ぢゃ", "ぢぃ", "ぢゅ", "ぢぇ", "ぢょ"],
        b"dh" => &["でゃ", "でぃ", "でゅ", "でぇ", "でょ"],
        b"dw" => &["どぁ", "どぃ", "どぅ", "どぇ", "どぉ"],
        b"ny" => &["にゃ", "にぃ", "にゅ", "にぇ", "にょ"],
        b"hy" => &["ひゃ", "ひぃ", "ひゅ", "ひぇ", "ひょ"],
        b"fy" => &["ふゃ", "ふぃ", "ふゅ", "ふぇ", "ふょ"],
        b"fw" => &["ふぁ", "ふぃ", "ふぅ", "ふぇ", "ふぉ"],
        b"by" => &["びゃ", "びぃ", "びゅ", "びぇ", "びょ"],
        b"py" => &["ぴゃ", "ぴぃ", "ぴゅ", "ぴぇ", "ぴょ"],
        b"my" => &["みゃ", "みぃ", "みゅ", "みぇ", "みょ"],
        b"ry" => &["りゃ", "りぃ", "りゅ", "りぇ", "りょ"],
        b"vy" => &["ゔゃ", "ゔぃ", "ゔゅ", "ゔぇ", "ゔょ"],
        b"wh" => &["うぁ", "うぃ", "う", "うぇ", "うぉ"],
        b"ly" | b"xy" => &["ゃ", "ぃ", "ゅ", "ぇ", "ょ"],
        _ => return None,
    };
    Some(row[vi])
}

fn match_romaji_2(s: &[u8]) -> Option<&'static str> {
    if matches!(s, b"nn" | b"n'" | b"xn") {
        return Some("ん");
    }
    let vi = vowel_idx(s[1])?;
    let row: &[&str; 5] = match s[0] {
        b'k' => &["か", "き", "く", "け", "こ"],
        b'c' => &["か", "し", "く", "せ", "こ"],
        b'q' => &["くぁ", "くぃ", "く", "くぇ", "くぉ"],
        b'g' => &["が", "ぎ", "ぐ", "げ", "ご"],
        b's' => &["さ", "し", "す", "せ", "そ"],
        b'z' => &["ざ", "じ", "ず", "ぜ", "ぞ"],
        b'j' => &["じゃ", "じ", "じゅ", "じぇ", "じょ"],
        b't' => &["た", "ち", "つ", "て", "と"],
        b'd' => &["だ", "ぢ", "づ", "で", "ど"],
        b'n' => &["な", "に", "ぬ", "ね", "の"],
        b'h' => &["は", "ひ", "ふ", "へ", "ほ"],
        b'f' => &["ふぁ", "ふぃ", "ふ", "ふぇ", "ふぉ"],
        b'b' => &["ば", "び", "ぶ", "べ", "ぼ"],
        b'p' => &["ぱ", "ぴ", "ぷ", "ぺ", "ぽ"],
        b'm' => &["ま", "み", "む", "め", "も"],
        b'y' => &["や", "い", "ゆ", "いぇ", "よ"],
        b'r' => &["ら", "り", "る", "れ", "ろ"],
        b'w' => &["わ", "うぃ", "う", "うぇ", "を"],
        b'v' => &["ゔぁ", "ゔぃ", "ゔ", "ゔぇ", "ゔぉ"],
        b'l' | b'x' => &["ぁ", "ぃ", "ぅ", "ぇ", "ぉ"],
        _ => return None,
    };
    Some(row[vi])
}

struct SynonymEntry {
    names: &'static [&'static str],
    stems: &'static [&'static str],
    synonyms: &'static [&'static str],
}

const BUILTIN_SYNONYMS: &[SynonymEntry] = &[
    SynonymEntry { names: &["電卓", "calculator"], stems: &["calc"], synonyms: &["でんたく", "けいさんき", "calculator", "calc"] },
    SynonymEntry { names: &["メモ帳", "notepad"], stems: &["notepad"], synonyms: &["めもちょう", "めも", "notepad", "editor"] },
    SynonymEntry { names: &["設定", "settings"], stems: &["systemsettings"], synonyms: &["せってい", "settings", "system settings"] },
    SynonymEntry { names: &["ペイント", "paint"], stems: &["mspaint", "pbrush"], synonyms: &["ぺいんと", "おえかき", "paint", "mspaint"] },
    SynonymEntry { names: &["コントロールパネル", "controlpanel"], stems: &["control"], synonyms: &["こんとろーるぱねる", "こんぱね", "control panel", "control"] },
    SynonymEntry { names: &["タスクマネージャー", "taskmanager"], stems: &["taskmgr"], synonyms: &["たすくまねーじゃー", "たすまね", "task manager", "taskmgr"] },
    SynonymEntry { names: &["タスクスケジューラ", "タスクスケジューラー", "taskscheduler"], stems: &["taskschd"], synonyms: &["たすくすけじゅーらー", "たすくすけじゅーら", "task scheduler", "taskschd"] },
    SynonymEntry { names: &["エクスプローラー", "fileexplorer"], stems: &["explorer"], synonyms: &["えくすぷろーらー", "ふぁいる", "file explorer", "explorer"] },
    SynonymEntry { names: &["コマンドプロンプト", "commandprompt"], stems: &["cmd"], synonyms: &["こまんどぷろんぷと", "こまんど", "command prompt", "cmd"] },
    SynonymEntry { names: &["windowspowershell", "powershell"], stems: &["powershell", "pwsh"], synonyms: &["ぱわーしぇる", "powershell", "pwsh"] },
    SynonymEntry { names: &["ターミナル", "windowsterminal"], stems: &["wt"], synonyms: &["たーみなる", "windows terminal", "terminal", "wt"] },
    SynonymEntry { names: &["付箋", "stickynotes"], stems: &["stikynot"], synonyms: &["ふせん", "めも", "sticky notes", "fusen"] },
    SynonymEntry { names: &["切り取り&スケッチ", "snip&sketch"], stems: &["screensketch"], synonyms: &["きりとりとすけっち", "きりとり", "すくしょ", "screenshot", "snip"] },
    SynonymEntry { names: &["snippingtool"], stems: &["snippingtool"], synonyms: &["すにっぴんぐつーる", "きりとり", "すくしょ", "snipping tool", "screenshot"] },
    SynonymEntry { names: &["レジストリエディター", "registryeditor"], stems: &["regedit"], synonyms: &["れじすとりえでぃたー", "れじすとり", "registry editor", "regedit"] },
    SynonymEntry { names: &["デバイスマネージャー", "devicemanager"], stems: &["devmgmt"], synonyms: &["でばいすまねーじゃー", "でばまね", "device manager", "devmgmt"] },
    SynonymEntry { names: &["ディスクの管理", "diskmanagement"], stems: &["diskmgmt"], synonyms: &["でぃすくのかんり", "ぢすくのかんり", "disk management", "diskmgmt"] },
    SynonymEntry { names: &["イベントビューアー", "eventviewer"], stems: &["eventvwr"], synonyms: &["いべんとびゅーあー", "event viewer", "eventvwr"] },
    SynonymEntry { names: &["サービス", "services"], stems: &["services"], synonyms: &["さーびす", "services"] },
    SynonymEntry { names: &["リモートデスクトップ接続", "remotedesktopconnection"], stems: &["mstsc"], synonyms: &["りもーとですくとっぷせつぞく", "りもーとですくとっぷ", "remote desktop", "rdp", "mstsc"] },
    SynonymEntry { names: &["拡大鏡", "magnifier"], stems: &["magnify"], synonyms: &["かくだいきょう", "るーぺ", "magnifier", "magnify"] },
    SynonymEntry { names: &["文字コード表", "charactermap"], stems: &["charmap"], synonyms: &["もじこーどひょう", "character map", "charmap"] },
    SynonymEntry { names: &["時計", "クロック", "アラーム&クロック", "clock"], stems: &["timedate"], synonyms: &["とけい", "くろっく", "あらーむ", "たいまー", "clock", "timer"] },
    SynonymEntry { names: &["フォト", "photos"], stems: &["photos"], synonyms: &["ふぉと", "しゃしん", "がぞう", "photos"] },
    SynonymEntry { names: &["カメラ", "camera"], stems: &["camera"], synonyms: &["かめら", "さつえい", "camera"] },
    SynonymEntry { names: &["カレンダー", "calendar"], stems: &["calendar"], synonyms: &["かれんだー", "よてい", "calendar"] },
    SynonymEntry { names: &["メール", "outlook"], stems: &["hxmail", "olk", "outlook"], synonyms: &["めーる", "あうとるっく", "mail", "outlook"] },
    SynonymEntry { names: &["microsoftstore"], stems: &["winstore.app"], synonyms: &["すとあ", "まいくろそふとすとあ", "microsoft store", "store"] },
    SynonymEntry { names: &["windowsセキュリティ", "windowsdefender"], stems: &["secochealth"], synonyms: &["せきゅりてぃ", "でぃふぇんだー", "windows security", "defender"] },
    SynonymEntry { names: &["ディスククリーンアップ", "diskcleanup"], stems: &["cleanmgr"], synonyms: &["でぃすくくりーんあっぷ", "くりーんあっぷ", "disk cleanup", "cleanmgr"] },
    SynonymEntry { names: &["ドライブのデフラグと最適化", "optimizedrives"], stems: &["dfrgui"], synonyms: &["でふらぐ", "どらいぶのさいてきか", "defragment", "dfrgui"] },
    SynonymEntry { names: &["システム情報", "systeminformation"], stems: &["msinfo32"], synonyms: &["しすてむじょうほう", "system information", "msinfo32"] },
    SynonymEntry { names: &["システム構成", "systemconfiguration"], stems: &["msconfig"], synonyms: &["しすてむこうせい", "system configuration", "msconfig"] },
    SynonymEntry { names: &["リソースモニター", "resourcemonitor"], stems: &["resmon"], synonyms: &["りそーすもにたー", "resource monitor", "resmon"] },
    SynonymEntry { names: &["パフォーマンスモニター", "performancemonitor"], stems: &["perfmon"], synonyms: &["ぱふぉーまんすもにたー", "performance monitor", "perfmon"] },
    SynonymEntry { names: &["コンピューターの管理", "computermanagement"], stems: &["compmgmt"], synonyms: &["こんぴゅーたーのかんり", "computer management", "compmgmt"] },
    SynonymEntry { names: &["スクリーンキーボード", "on-screenkeyboard"], stems: &["osk"], synonyms: &["すくりーんきーぼーど", "on-screen keyboard", "osk"] },
    SynonymEntry { names: &["ナレーター", "narrator"], stems: &["narrator"], synonyms: &["なれーたー", "よみあげ", "narrator"] },
    SynonymEntry { names: &["サウンドレコーダー", "ボイスレコーダー", "soundrecorder"], stems: &["soundrecorder"], synonyms: &["さうんどれこーだー", "ぼいすれこーだー", "ろくおん", "recorder"] },
    SynonymEntry { names: &["ファイル名を指定して実行", "run"], stems: &[], synonyms: &["ふぁいるめいをしていしてじっこう", "じっこう", "run"] },
    SynonymEntry { names: &["ごみ箱", "ゴミ箱", "recyclebin"], stems: &[], synonyms: &["ごみばこ", "recycle bin", "trash"] },
    SynonymEntry { names: &["ネットワーク接続", "networkconnections"], stems: &["ncpa"], synonyms: &["ねっとわーくせつぞく", "network connections", "ncpa"] },
];

/// Windows 日本語環境の代表的な標準アプリの読み・英語シノニム一覧を返す。
pub fn builtin_japanese_synonyms(name: &str, exec_stem: Option<&str>) -> &'static [&'static str] {
    let norm_name: String = name
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '\u{3000}')
        .map(|c| match c {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32((c as u32) - 0xFEE0).unwrap_or(c),
            _ => c,
        })
        .flat_map(char::to_lowercase)
        .collect();
    let norm_stem = exec_stem.map(|s| {
        let lower = s.trim().to_ascii_lowercase();
        lower
            .strip_suffix(".exe")
            .or_else(|| lower.strip_suffix(".msc"))
            .or_else(|| lower.strip_suffix(".cpl"))
            .unwrap_or(&lower)
            .to_string()
    });

    for entry in BUILTIN_SYNONYMS {
        if !norm_name.is_empty()
            && entry
                .names
                .iter()
                .any(|n| norm_name == *n || (n.len() >= 4 && norm_name.starts_with(n)))
        {
            return entry.synonyms;
        }
        if let Some(stem) = norm_stem.as_deref() {
            if !stem.is_empty() && entry.stems.iter().any(|st| *st == stem) {
                return entry.synonyms;
            }
        }
    }
    &[]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn romaji_hepburn_kunrei_and_trailing_consonants() {
        assert_eq!(romaji_to_hiragana("dentaku").as_deref(), Some("でんたく"));
        assert_eq!(romaji_to_hiragana("dentak").as_deref(), Some("でんた"));
        assert_eq!(romaji_to_hiragana("memochou").as_deref(), Some("めもちょう"));
        assert_eq!(romaji_to_hiragana("memotyou").as_deref(), Some("めもちょう"));
        assert_eq!(romaji_to_hiragana("memoch").as_deref(), Some("めも"));
        assert_eq!(romaji_to_hiragana("ta-minaru").as_deref(), Some("たーみなる"));
        assert_eq!(romaji_to_hiragana("shisutemu").as_deref(), Some("しすてむ"));
        assert_eq!(romaji_to_hiragana("sisutemu").as_deref(), Some("しすてむ"));
        assert_eq!(romaji_to_hiragana("chizu").as_deref(), Some("ちず"));
        assert_eq!(romaji_to_hiragana("tizu").as_deref(), Some("ちず"));
        assert_eq!(romaji_to_hiragana("tsuki").as_deref(), Some("つき"));
        assert_eq!(romaji_to_hiragana("tuki").as_deref(), Some("つき"));
        assert_eq!(romaji_to_hiragana("fusen").as_deref(), Some("ふせ"));
        assert_eq!(romaji_to_hiragana_exact_n("fusen").as_deref(), Some("ふせん"));
        assert_eq!(romaji_to_hiragana_exact_n("dentaku"), None);
        assert_eq!(romaji_to_hiragana("selts").as_deref(), Some("せ"));
        assert_eq!(romaji_to_hiragana("husenn").as_deref(), Some("ふせん"));
        assert_eq!(romaji_to_hiragana("jisho").as_deref(), Some("じしょ"));
        assert_eq!(romaji_to_hiragana("zisyasya").as_deref(), Some("じしゃしゃ"));
        assert_eq!(romaji_to_hiragana("zyanpu").as_deref(), Some("じゃんぷ"));
        assert_eq!(romaji_to_hiragana("settei").as_deref(), Some("せってい"));
        assert_eq!(romaji_to_hiragana("vscode"), None);
        assert_eq!(romaji_to_hiragana("wt.exe"), None);
        assert_eq!(romaji_to_hiragana("-"), None);
    }

    #[test]
    fn builtin_synonyms_cover_standard_japanese_apps() {
        assert!(BUILTIN_SYNONYMS.len() >= 30);
        assert!(builtin_japanese_synonyms("電卓", None).contains(&"でんたく"));
        assert!(builtin_japanese_synonyms("コントロール パネル", None).contains(&"こんぱね"));
        assert!(builtin_japanese_synonyms("切り取り ＆ スケッチ", None).contains(&"きりとり"));
        assert!(builtin_japanese_synonyms("Unknown", Some("regedit")).contains(&"れじすとり"));
        assert!(builtin_japanese_synonyms("タスク スケジューラ", None).contains(&"taskschd"));
    }
}
