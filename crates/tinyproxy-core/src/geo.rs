//! Local region detection: node-name parsing first, then an offline
//! DB-IP Country Lite MMDB database. No node server list ever leaves
//! the machine for region lookup.
//!
//! IP geolocation data by DB-IP (https://db-ip.com), CC BY 4.0.

use std::io::Read;
use std::net::{IpAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::core_download::DownloadProgress;

use serde::Deserialize;

/// (ISO code, Chinese name, country keywords, [(city, city keywords)])
/// Keywords include Chinese/English names and abbreviations; pure-ASCII
/// keywords only match on word boundaries (so "US" does not hit "AUS").
type Entry = (
    &'static str,
    &'static str,
    &'static [&'static str],
    &'static [(&'static str, &'static [&'static str])],
);

const ENTRIES: &[Entry] = &[
    (
        "HK",
        "香港",
        &["香港", "Hong Kong", "HongKong", "HK"],
        &[("香港", &["HKG"])],
    ),
    (
        "TW",
        "台湾",
        &["台湾", "台灣", "Taiwan", "TW"],
        &[
            ("台北", &["台北", "Taipei", "TPE"]),
            ("高雄", &["高雄", "Kaohsiung"]),
        ],
    ),
    ("MO", "澳门", &["澳门", "澳門", "Macau", "Macao", "MO"], &[]),
    (
        "CN",
        "中国",
        &["中国", "China", "CN"],
        &[
            ("北京", &["北京", "Beijing"]),
            ("上海", &["上海", "Shanghai"]),
            ("广州", &["广州", "Guangzhou"]),
            ("深圳", &["深圳", "Shenzhen"]),
            ("成都", &["成都", "Chengdu"]),
            ("杭州", &["杭州", "Hangzhou"]),
        ],
    ),
    (
        "JP",
        "日本",
        &["日本", "Japan", "JP"],
        &[
            ("东京", &["东京", "東京", "Tokyo", "NRT", "HND", "TYO"]),
            ("大阪", &["大阪", "Osaka", "KIX"]),
            ("名古屋", &["名古屋", "Nagoya"]),
            ("福冈", &["福冈", "Fukuoka"]),
        ],
    ),
    (
        "KR",
        "韩国",
        &["韩国", "韓國", "Korea", "KR"],
        &[
            ("首尔", &["首尔", "首爾", "Seoul", "ICN"]),
            ("釜山", &["釜山", "Busan"]),
        ],
    ),
    ("SG", "新加坡", &["新加坡", "Singapore", "SG", "SIN"], &[]),
    (
        "US",
        "美国",
        &["美国", "美國", "United States", "America", "USA", "US"],
        &[
            ("洛杉矶", &["洛杉矶", "Los Angeles", "LAX"]),
            ("圣何塞", &["圣何塞", "San Jose", "SJC"]),
            ("西雅图", &["西雅图", "Seattle", "SEA"]),
            ("纽约", &["纽约", "New York", "NYC"]),
            ("芝加哥", &["芝加哥", "Chicago", "ORD"]),
            ("达拉斯", &["达拉斯", "Dallas", "DFW"]),
            ("硅谷", &["硅谷", "Silicon Valley"]),
            ("旧金山", &["旧金山", "San Francisco", "SFO"]),
            ("凤凰城", &["凤凰城", "Phoenix"]),
            ("丹佛", &["丹佛", "Denver"]),
            ("亚特兰大", &["亚特兰大", "Atlanta"]),
            ("迈阿密", &["迈阿密", "Miami"]),
            ("波特兰", &["波特兰", "Portland"]),
            ("拉斯维加斯", &["拉斯维加斯", "Las Vegas"]),
            ("休斯顿", &["休斯顿", "Houston"]),
            ("华盛顿", &["华盛顿", "Washington"]),
        ],
    ),
    (
        "GB",
        "英国",
        &["英国", "英國", "United Kingdom", "Britain", "UK", "GB"],
        &[("伦敦", &["伦敦", "倫敦", "London", "LHR"])],
    ),
    (
        "DE",
        "德国",
        &["德国", "德國", "Germany", "DE"],
        &[
            ("法兰克福", &["法兰克福", "Frankfurt", "FRA"]),
            ("柏林", &["柏林", "Berlin"]),
            ("慕尼黑", &["慕尼黑", "Munich"]),
        ],
    ),
    (
        "FR",
        "法国",
        &["法国", "法國", "France", "FR"],
        &[
            ("巴黎", &["巴黎", "Paris", "CDG"]),
            ("马赛", &["马赛", "Marseille"]),
        ],
    ),
    (
        "NL",
        "荷兰",
        &["荷兰", "荷蘭", "Netherlands", "Holland", "NL"],
        &[
            ("阿姆斯特丹", &["阿姆斯特丹", "Amsterdam", "AMS"]),
            ("鹿特丹", &["鹿特丹", "Rotterdam"]),
        ],
    ),
    (
        "CA",
        "加拿大",
        &["加拿大", "Canada", "CA"],
        &[
            ("多伦多", &["多伦多", "Toronto", "YYZ"]),
            ("温哥华", &["温哥华", "Vancouver", "YVR"]),
            ("蒙特利尔", &["蒙特利尔", "Montreal"]),
        ],
    ),
    (
        "AU",
        "澳大利亚",
        &["澳大利亚", "澳洲", "Australia", "AU"],
        &[
            ("悉尼", &["悉尼", "Sydney", "SYD"]),
            ("墨尔本", &["墨尔本", "Melbourne"]),
            ("珀斯", &["珀斯", "Perth"]),
            ("布里斯班", &["布里斯班", "Brisbane"]),
        ],
    ),
    (
        "IN",
        "印度",
        &["印度", "India", "IN"],
        &[
            ("孟买", &["孟买", "Mumbai"]),
            ("德里", &["德里", "Delhi"]),
            ("班加罗尔", &["班加罗尔", "Bangalore", "Bengaluru"]),
        ],
    ),
    (
        "RU",
        "俄罗斯",
        &["俄罗斯", "俄羅斯", "Russia", "RU"],
        &[
            ("莫斯科", &["莫斯科", "Moscow"]),
            (
                "圣彼得堡",
                &["圣彼得堡", "Saint Petersburg", "St Petersburg"],
            ),
        ],
    ),
    (
        "BR",
        "巴西",
        &["巴西", "Brazil", "BR"],
        &[("圣保罗", &["圣保罗", "Sao Paulo", "São Paulo"])],
    ),
    (
        "TR",
        "土耳其",
        &["土耳其", "Turkey", "Turkiye", "Türkiye", "TR"],
        &[("伊斯坦布尔", &["伊斯坦布尔", "Istanbul"])],
    ),
    (
        "TH",
        "泰国",
        &["泰国", "泰國", "Thailand", "TH"],
        &[("曼谷", &["曼谷", "Bangkok", "BKK"])],
    ),
    (
        "VN",
        "越南",
        &["越南", "Vietnam", "VN"],
        &[
            ("胡志明", &["胡志明", "Ho Chi Minh"]),
            ("河内", &["河内", "Hanoi"]),
        ],
    ),
    (
        "MY",
        "马来西亚",
        &["马来西亚", "馬來西亞", "Malaysia", "MY"],
        &[("吉隆坡", &["吉隆坡", "Kuala Lumpur", "KUL"])],
    ),
    (
        "PH",
        "菲律宾",
        &["菲律宾", "菲律賓", "Philippines", "PH"],
        &[("马尼拉", &["马尼拉", "Manila"])],
    ),
    (
        "ID",
        "印度尼西亚",
        &["印度尼西亚", "印尼", "Indonesia", "ID"],
        &[("雅加达", &["雅加达", "Jakarta"])],
    ),
    (
        "AE",
        "阿联酋",
        &["阿联酋", "阿聯酋", "United Arab Emirates", "UAE", "AE"],
        &[("迪拜", &["迪拜", "Dubai", "DXB"])],
    ),
    (
        "CH",
        "瑞士",
        &["瑞士", "Switzerland", "CH"],
        &[("苏黎世", &["苏黎世", "Zurich", "Zürich"])],
    ),
    (
        "SE",
        "瑞典",
        &["瑞典", "Sweden", "SE"],
        &[("斯德哥尔摩", &["斯德哥尔摩", "Stockholm"])],
    ),
    (
        "ES",
        "西班牙",
        &["西班牙", "Spain", "ES"],
        &[
            ("马德里", &["马德里", "Madrid"]),
            ("巴塞罗那", &["巴塞罗那", "Barcelona"]),
        ],
    ),
    (
        "IT",
        "意大利",
        &["意大利", "Italy", "IT"],
        &[("米兰", &["米兰", "Milan"]), ("罗马", &["罗马", "Rome"])],
    ),
    (
        "PL",
        "波兰",
        &["波兰", "波蘭", "Poland", "PL"],
        &[("华沙", &["华沙", "Warsaw"])],
    ),
    (
        "UA",
        "乌克兰",
        &["乌克兰", "烏克蘭", "Ukraine", "UA"],
        &[("基辅", &["基辅", "Kyiv", "Kiev"])],
    ),
    ("MX", "墨西哥", &["墨西哥", "Mexico", "MX"], &[]),
    (
        "AR",
        "阿根廷",
        &["阿根廷", "Argentina", "AR"],
        &[("布宜诺斯艾利斯", &["布宜诺斯艾利斯", "Buenos Aires"])],
    ),
    (
        "CL",
        "智利",
        &["智利", "Chile", "CL"],
        &[("圣地亚哥", &["圣地亚哥", "Santiago"])],
    ),
    (
        "ZA",
        "南非",
        &["南非", "South Africa", "ZA"],
        &[("约翰内斯堡", &["约翰内斯堡", "Johannesburg"])],
    ),
    (
        "EG",
        "埃及",
        &["埃及", "Egypt", "EG"],
        &[("开罗", &["开罗", "Cairo"])],
    ),
    (
        "NZ",
        "新西兰",
        &["新西兰", "新西蘭", "New Zealand", "NZ"],
        &[("奥克兰", &["奥克兰", "Auckland", "AKL"])],
    ),
    (
        "IE",
        "爱尔兰",
        &["爱尔兰", "愛爾蘭", "Ireland", "IE"],
        &[("都柏林", &["都柏林", "Dublin"])],
    ),
    (
        "FI",
        "芬兰",
        &["芬兰", "芬蘭", "Finland", "FI"],
        &[("赫尔辛基", &["赫尔辛基", "Helsinki"])],
    ),
    (
        "NO",
        "挪威",
        &["挪威", "Norway", "NO"],
        &[("奥斯陆", &["奥斯陆", "Oslo"])],
    ),
    (
        "DK",
        "丹麦",
        &["丹麦", "丹麥", "Denmark", "DK"],
        &[("哥本哈根", &["哥本哈根", "Copenhagen"])],
    ),
    (
        "AT",
        "奥地利",
        &["奥地利", "奧地利", "Austria", "AT"],
        &[("维也纳", &["维也纳", "Vienna"])],
    ),
    (
        "BE",
        "比利时",
        &["比利时", "比利時", "Belgium", "BE"],
        &[("布鲁塞尔", &["布鲁塞尔", "Brussels"])],
    ),
    (
        "CZ",
        "捷克",
        &["捷克", "Czech", "Czechia", "CZ"],
        &[("布拉格", &["布拉格", "Prague"])],
    ),
    (
        "HU",
        "匈牙利",
        &["匈牙利", "Hungary", "HU"],
        &[("布达佩斯", &["布达佩斯", "Budapest"])],
    ),
    (
        "PT",
        "葡萄牙",
        &["葡萄牙", "Portugal", "PT"],
        &[("里斯本", &["里斯本", "Lisbon"])],
    ),
    (
        "GR",
        "希腊",
        &["希腊", "希臘", "Greece", "GR"],
        &[("雅典", &["雅典", "Athens"])],
    ),
    (
        "IL",
        "以色列",
        &["以色列", "Israel", "IL"],
        &[("特拉维夫", &["特拉维夫", "Tel Aviv"])],
    ),
    (
        "QA",
        "卡塔尔",
        &["卡塔尔", "卡塔爾", "Qatar", "QA"],
        &[("多哈", &["多哈", "Doha"])],
    ),
    (
        "SA",
        "沙特阿拉伯",
        &["沙特", "沙特阿拉伯", "Saudi Arabia", "SA"],
        &[("利雅得", &["利雅得", "Riyadh"])],
    ),
    (
        "PK",
        "巴基斯坦",
        &["巴基斯坦", "Pakistan", "PK"],
        &[("卡拉奇", &["卡拉奇", "Karachi"])],
    ),
    (
        "BD",
        "孟加拉国",
        &["孟加拉", "孟加拉国", "Bangladesh", "BD"],
        &[("达卡", &["达卡", "Dhaka"])],
    ),
    (
        "LK",
        "斯里兰卡",
        &["斯里兰卡", "斯里蘭卡", "Sri Lanka", "LK"],
        &[],
    ),
    (
        "NP",
        "尼泊尔",
        &["尼泊尔", "尼泊爾", "Nepal", "NP"],
        &[("加德满都", &["加德满都", "Kathmandu"])],
    ),
    (
        "KH",
        "柬埔寨",
        &["柬埔寨", "Cambodia", "KH"],
        &[("金边", &["金边", "Phnom Penh"])],
    ),
    (
        "MM",
        "缅甸",
        &["缅甸", "緬甸", "Myanmar", "Burma", "MM"],
        &[("仰光", &["仰光", "Yangon"])],
    ),
    (
        "LA",
        "老挝",
        &["老挝", "老撾", "Laos", "LA"],
        &[("万象", &["万象", "Vientiane"])],
    ),
    (
        "MN",
        "蒙古",
        &["蒙古", "Mongolia", "MN"],
        &[("乌兰巴托", &["乌兰巴托", "Ulaanbaatar"])],
    ),
    (
        "KZ",
        "哈萨克斯坦",
        &["哈萨克斯坦", "哈薩克斯坦", "Kazakhstan", "KZ"],
        &[("阿拉木图", &["阿拉木图", "Almaty"])],
    ),
    (
        "UZ",
        "乌兹别克斯坦",
        &["乌兹别克斯坦", "烏茲別克斯坦", "Uzbekistan", "UZ"],
        &[("塔什干", &["塔什干", "Tashkent"])],
    ),
    (
        "GE",
        "格鲁吉亚",
        &["格鲁吉亚", "格魯吉亞", "Georgia", "GE"],
        &[("第比利斯", &["第比利斯", "Tbilisi"])],
    ),
    (
        "AM",
        "亚美尼亚",
        &["亚美尼亚", "亞美尼亞", "Armenia", "AM"],
        &[("埃里温", &["埃里温", "Yerevan"])],
    ),
    (
        "AZ",
        "阿塞拜疆",
        &["阿塞拜疆", "Azerbaijan", "AZ"],
        &[("巴库", &["巴库", "Baku"])],
    ),
    (
        "MD",
        "摩尔多瓦",
        &["摩尔多瓦", "摩爾多瓦", "Moldova", "MD"],
        &[],
    ),
    (
        "RO",
        "罗马尼亚",
        &["罗马尼亚", "羅馬尼亞", "Romania", "RO"],
        &[("布加勒斯特", &["布加勒斯特", "Bucharest"])],
    ),
    (
        "BG",
        "保加利亚",
        &["保加利亚", "保加利亞", "Bulgaria", "BG"],
        &[("索非亚", &["索非亚", "Sofia"])],
    ),
    (
        "HR",
        "克罗地亚",
        &["克罗地亚", "克羅地亞", "Croatia", "HR"],
        &[("萨格勒布", &["萨格勒布", "Zagreb"])],
    ),
    (
        "RS",
        "塞尔维亚",
        &["塞尔维亚", "塞爾維亞", "Serbia", "RS"],
        &[("贝尔格莱德", &["贝尔格莱德", "Belgrade"])],
    ),
    ("SK", "斯洛伐克", &["斯洛伐克", "Slovakia", "SK"], &[]),
    (
        "LT",
        "立陶宛",
        &["立陶宛", "Lithuania", "LT"],
        &[("维尔纽斯", &["维尔纽斯", "Vilnius"])],
    ),
    (
        "LV",
        "拉脱维亚",
        &["拉脱维亚", "拉脫維亞", "Latvia", "LV"],
        &[("里加", &["里加", "Riga"])],
    ),
    (
        "EE",
        "爱沙尼亚",
        &["爱沙尼亚", "愛沙尼亞", "Estonia", "EE"],
        &[("塔林", &["塔林", "Tallinn"])],
    ),
    (
        "IS",
        "冰岛",
        &["冰岛", "冰島", "Iceland", "IS"],
        &[("雷克雅未克", &["雷克雅未克", "Reykjavik"])],
    ),
    (
        "LU",
        "卢森堡",
        &["卢森堡", "盧森堡", "Luxembourg", "LU"],
        &[],
    ),
    ("MT", "马耳他", &["马耳他", "馬耳他", "Malta", "MT"], &[]),
    ("CY", "塞浦路斯", &["塞浦路斯", "Cyprus", "CY"], &[]),
    (
        "PE",
        "秘鲁",
        &["秘鲁", "秘魯", "Peru", "PE"],
        &[("利马", &["利马", "Lima"])],
    ),
    (
        "CO",
        "哥伦比亚",
        &["哥伦比亚", "哥倫比亞", "Colombia", "CO"],
        &[("波哥大", &["波哥大", "Bogota", "Bogotá"])],
    ),
    (
        "VE",
        "委内瑞拉",
        &["委内瑞拉", "委內瑞拉", "Venezuela", "VE"],
        &[],
    ),
    (
        "EC",
        "厄瓜多尔",
        &["厄瓜多尔", "厄瓜多爾", "Ecuador", "EC"],
        &[],
    ),
    (
        "BO",
        "玻利维亚",
        &["玻利维亚", "玻利維亞", "Bolivia", "BO"],
        &[],
    ),
    ("PY", "巴拉圭", &["巴拉圭", "Paraguay", "PY"], &[]),
    (
        "UY",
        "乌拉圭",
        &["乌拉圭", "Uruguay", "UY"],
        &[("蒙得维的亚", &["蒙得维的亚", "Montevideo"])],
    ),
    (
        "NG",
        "尼日利亚",
        &["尼日利亚", "尼日利亞", "Nigeria", "NG"],
        &[("拉各斯", &["拉各斯", "Lagos"])],
    ),
    (
        "KE",
        "肯尼亚",
        &["肯尼亚", "肯尼亞", "Kenya", "KE"],
        &[("内罗毕", &["内罗毕", "Nairobi"])],
    ),
    (
        "MA",
        "摩洛哥",
        &["摩洛哥", "Morocco", "MA"],
        &[("卡萨布兰卡", &["卡萨布兰卡", "Casablanca"])],
    ),
    (
        "DZ",
        "阿尔及利亚",
        &["阿尔及利亚", "阿爾及利亞", "Algeria", "DZ"],
        &[],
    ),
    ("TN", "突尼斯", &["突尼斯", "Tunisia", "TN"], &[]),
    ("GH", "加纳", &["加纳", "加納", "Ghana", "GH"], &[]),
    (
        "ET",
        "埃塞俄比亚",
        &["埃塞俄比亚", "埃塞俄比亞", "Ethiopia", "ET"],
        &[],
    ),
    ("AO", "安哥拉", &["安哥拉", "Angola", "AO"], &[]),
    (
        "TZ",
        "坦桑尼亚",
        &["坦桑尼亚", "坦桑尼亞", "Tanzania", "TZ"],
        &[],
    ),
    ("UG", "乌干达", &["乌干达", "烏干達", "Uganda", "UG"], &[]),
    ("ZM", "赞比亚", &["赞比亚", "贊比亞", "Zambia", "ZM"], &[]),
    (
        "ZW",
        "津巴布韦",
        &["津巴布韦", "津巴布韋", "Zimbabwe", "ZW"],
        &[],
    ),
    ("MZ", "莫桑比克", &["莫桑比克", "Mozambique", "MZ"], &[]),
    ("CM", "喀麦隆", &["喀麦隆", "Cameroon", "CM"], &[]),
    (
        "SN",
        "塞内加尔",
        &["塞内加尔", "塞內加爾", "Senegal", "SN"],
        &[],
    ),
    (
        "CI",
        "科特迪瓦",
        &["科特迪瓦", "Côte d'Ivoire", "Ivory Coast", "CI"],
        &[],
    ),
];

/// Chinese label for an ISO country code, if known.
pub fn country_name_zh(code: &str) -> Option<&'static str> {
    ENTRIES
        .iter()
        .find(|(c, _, _, _)| c.eq_ignore_ascii_case(code))
        .map(|(_, zh, _, _)| *zh)
}

fn entry_by_code(code: &str) -> Option<&'static Entry> {
    ENTRIES.iter().find(|(c, _, _, _)| *c == code)
}

/// Decode the first flag emoji (pair of regional indicators) to a code.
fn flag_country_code(name: &str) -> Option<String> {
    let mut chars = name.chars();
    while let Some(c) = chars.next() {
        let v = c as u32;
        if (0x1F1E6..=0x1F1FF).contains(&v) {
            let next = chars.next()?;
            let v2 = next as u32;
            if (0x1F1E6..=0x1F1FF).contains(&v2) {
                let a = (b'A' + (v - 0x1F1E6) as u8) as char;
                let b = (b'A' + (v2 - 0x1F1E6) as u8) as char;
                return Some(format!("{a}{b}"));
            }
            return None;
        }
    }
    None
}

/// Find `keyword` in `name`; ASCII keywords need word boundaries.
/// Returns byte position. Case-insensitive for ASCII.
fn find_keyword(name: &str, keyword: &str) -> Option<usize> {
    if keyword.is_ascii() {
        let hay = name.to_ascii_lowercase();
        let needle = keyword.to_ascii_lowercase();
        let bytes = hay.as_bytes();
        let mut from = 0;
        while let Some(rel) = hay[from..].find(&needle) {
            let pos = from + rel;
            let before_ok = pos == 0 || !bytes[pos - 1].is_ascii_alphanumeric();
            let end = pos + needle.len();
            let after_ok = end >= bytes.len() || !bytes[end].is_ascii_alphanumeric();
            if before_ok && after_ok {
                return Some(pos);
            }
            from = pos + 1;
        }
        None
    } else {
        name.find(keyword)
    }
}

/// Best keyword match in the table. City and country matches are
/// tracked separately: when both point at the same country the city
/// wins (印度尼西亚雅加达), otherwise the longest keyword wins
/// (印度尼西亚 over 印度), ties broken by earliest position.
fn best_match(name: &str) -> Option<(&'static Entry, Option<&'static str>)> {
    type Hit = (&'static Entry, Option<&'static str>, usize, usize);
    let mut best_country: Option<Hit> = None;
    let mut best_city: Option<Hit> = None;
    let consider =
        |slot: &mut Option<Hit>, entry: &'static Entry, city: Option<&'static str>, kw: &str| {
            if let Some(pos) = find_keyword(name, kw) {
                let len = kw.chars().count();
                let better = match slot {
                    None => true,
                    Some((_, _, bl, bp)) => len > *bl || (len == *bl && pos < *bp),
                };
                if better {
                    *slot = Some((entry, city, len, pos));
                }
            }
        };
    for entry in ENTRIES {
        for kw in entry.2 {
            consider(&mut best_country, entry, None, kw);
        }
        for (city, kws) in entry.3 {
            for kw in *kws {
                consider(&mut best_city, entry, Some(city), kw);
            }
        }
    }
    match (best_country, best_city) {
        (None, None) => None,
        (Some((e, _, _, _)), None) => Some((e, None)),
        (None, Some((e, c, _, _))) => Some((e, c)),
        (Some((ce, _, cl, cp)), Some((te, tc, tl, tp))) => {
            if ce.0 == te.0 || tl > cl || (tl == cl && tp <= cp) {
                Some((te, tc))
            } else {
                Some((ce, None))
            }
        }
    }
}

/// Region label from a node name, e.g. "日本 · 东京" or "香港".
pub fn region_from_name(name: &str) -> Option<String> {
    if let Some(code) = flag_country_code(name) {
        if let Some(entry) = entry_by_code(&code) {
            // Enrich with a city keyword from the same country if present.
            let city = entry.3.iter().find_map(|(city, kws)| {
                kws.iter()
                    .any(|kw| find_keyword(name, kw).is_some())
                    .then_some(*city)
            });
            return Some(match city {
                Some(c) if c != entry.1 => format!("{} · {c}", entry.1),
                _ => entry.1.to_string(),
            });
        }
        return Some(code);
    }
    let (entry, city) = best_match(name)?;
    Some(match city {
        Some(c) if c != entry.1 => format!("{} · {c}", entry.1),
        _ => entry.1.to_string(),
    })
}

// ---- Offline DB-IP Country Lite database ----

const DB_MAX_AGE: Duration = Duration::from_secs(35 * 24 * 3600);

pub fn geoip_db_path(data_dir: &Path) -> PathBuf {
    data_dir.join("geoip").join("dbip-country-lite.mmdb")
}

fn dbip_url(year: i64, month: u32) -> String {
    format!("https://download.db-ip.com/free/dbip-country-lite-{year:04}-{month:02}.mmdb.gz")
}

/// Current month first, previous month as fallback (new month's file
/// may not be published yet).
fn candidate_urls(year: i64, month: u32) -> [String; 2] {
    let (py, pm) = if month == 1 {
        (year - 1, 12)
    } else {
        (year, month - 1)
    };
    [dbip_url(year, month), dbip_url(py, pm)]
}

/// (year, month) in UTC for a Unix timestamp, via civil-from-days.
fn year_month_utc(secs: u64) -> (i64, u32) {
    let days = (secs / 86400) as i64 + 719468;
    let era = days.div_euclid(146097);
    let doe = days.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month as u32)
}

fn db_is_fresh(path: &Path) -> bool {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .map(|t| t.elapsed().map(|age| age < DB_MAX_AGE).unwrap_or(true))
        .unwrap_or(false)
}

fn download_db(url: &str, dest: &Path) -> Result<(), String> {
    let dir = dest.parent().ok_or("geoip 目录无效")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let gz_path = dest.with_extension("mmdb.gz.tmp");
    let status = crate::silent_command("curl")
        .args(["-fsSL", "--max-time", "60", "-A", "TinyProxy/0.1", "-o"])
        .arg(&gz_path)
        .arg(url)
        .status()
        .map_err(|e| format!("调用 curl 失败：{e}"))?;
    if !status.success() {
        let _ = std::fs::remove_file(&gz_path);
        return Err(format!("下载 GeoIP 库失败（{url}）"));
    }
    let gz = std::fs::File::open(&gz_path).map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    flate2::read::GzDecoder::new(gz)
        .read_to_end(&mut raw)
        .map_err(|e| format!("解压 GeoIP 库失败：{e}"))?;
    let _ = std::fs::remove_file(&gz_path);
    // Sanity check before replacing a working database.
    maxminddb::Reader::from_source(raw.clone()).map_err(|e| format!("GeoIP 库无效：{e}"))?;
    let tmp = dest.with_extension("mmdb.tmp");
    std::fs::write(&tmp, &raw).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, dest).map_err(|e| e.to_string())?;
    Ok(())
}

/// Ensure the offline database exists and is reasonably fresh.
/// Downloads/updates when missing or older than 35 days; on failure
/// keeps any existing copy. Returns the path if a database is usable.
/// Blocking (network) — call from a background thread.
pub fn ensure_geoip_db(data_dir: &Path) -> Option<PathBuf> {
    let path = geoip_db_path(data_dir);
    if db_is_fresh(&path) {
        return Some(path);
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (year, month) = year_month_utc(now);
    for url in candidate_urls(year, month) {
        if download_db(&url, &path).is_ok() {
            return Some(path);
        }
    }
    path.exists().then_some(path)
}

#[derive(Deserialize)]
struct CountryRecord {
    country: Option<Country>,
}

#[derive(Deserialize)]
struct Country {
    iso_code: Option<String>,
}

type CachedReader = (PathBuf, SystemTime, maxminddb::Reader<Vec<u8>>);
static READER_CACHE: Mutex<Option<CachedReader>> = Mutex::new(None);

fn lookup_country_code(db_path: &Path, ip: IpAddr) -> Option<String> {
    let mtime = std::fs::metadata(db_path).and_then(|m| m.modified()).ok()?;
    let mut cache = READER_CACHE.lock().ok()?;
    let stale = match &*cache {
        Some((p, t, _)) => p != db_path || *t != mtime,
        None => true,
    };
    if stale {
        *cache = Some((
            db_path.to_path_buf(),
            mtime,
            maxminddb::Reader::open_readfile(db_path).ok()?,
        ));
    }
    let reader = &cache.as_ref()?.2;
    let record: Option<CountryRecord> = reader.lookup(ip).ok()?.decode().ok()?;
    record?.country?.iso_code
}

fn resolve_server_ip(server: &str) -> Option<IpAddr> {
    let host = server.trim().trim_matches(|c| c == '[' || c == ']');
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Some(ip);
    }
    (host, 0)
        .to_socket_addrs()
        .ok()?
        .next()
        .map(|addr| addr.ip())
}

/// Force-download the latest offline DB-IP Country Lite database into
/// `<data_dir>/geoip/`, replacing any existing copy only after verification.
/// Blocking (network) — call from a background thread.
pub fn update_geoip_db(data_dir: &Path) -> Result<PathBuf, String> {
    let path = geoip_db_path(data_dir);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (year, month) = year_month_utc(now);
    let mut last_err = String::from("下载 GeoIP 数据库失败");
    for url in candidate_urls(year, month) {
        match download_db(&url, &path) {
            Ok(()) => return Ok(path),
            Err(e) => last_err = e,
        }
    }
    Err(last_err)
}

/// Force-download the latest offline DB-IP Country Lite database with
/// real-time progress reporting and cancellation support.
pub fn download_geoip_with_progress(
    data_dir: PathBuf,
    cancel: Arc<AtomicBool>,
    tx: Sender<DownloadProgress>,
) {
    let send = |p: DownloadProgress| {
        let _ = tx.send(p);
    };

    let dest = geoip_db_path(&data_dir);
    let Some(dir) = dest.parent() else {
        send(DownloadProgress::Failed("geoip 目录无效".to_string()));
        return;
    };
    if let Err(e) = std::fs::create_dir_all(dir) {
        send(DownloadProgress::Failed(format!("创建 geoip 目录失败：{e}")));
        return;
    }

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (year, month) = year_month_utc(now);

    let mut candidates: Vec<(String, &'static str, bool)> = vec![
        (
            "https://testingcf.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/country.mmdb"
                .to_string(),
            "CDN 加速镜像",
            false,
        ),
        (
            "https://cdn.jsdelivr.net/gh/Loyalsoldier/geoip@release/Country.mmdb".to_string(),
            "jsDelivr 镜像",
            false,
        ),
    ];
    for url in candidate_urls(year, month) {
        candidates.push((url, "DB-IP 官方源", true));
    }

    let mut last_err = String::from("下载 GeoIP 数据库失败");
    for (url, source_label, is_gzip) in candidates {
        if cancel.load(Ordering::Relaxed) {
            send(DownloadProgress::Cancelled);
            return;
        }
        send(DownloadProgress::Stage(format!(
            "正在连接国家数据库（{source_label}）..."
        )));

        // Best-effort Content-Length lookup so the progress bar shows a ratio.
        let expected_size = crate::silent_command("curl")
            .args([
                "-fsSLI",
                "--connect-timeout",
                "6",
                "--max-time",
                "10",
                "-A",
                "TinyProxy/0.1",
                &url,
            ])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| {
                let text = String::from_utf8_lossy(&o.stdout);
                text.lines().rev().find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    if k.trim().eq_ignore_ascii_case("content-length") {
                        v.trim().parse::<u64>().ok()
                    } else {
                        None
                    }
                })
            })
            .unwrap_or(0);

        let dl_path = if is_gzip {
            dest.with_extension("mmdb.gz.tmp")
        } else {
            dest.with_extension("mmdb.dl.tmp")
        };
        let _ = std::fs::remove_file(&dl_path);
        let stage = format!("正在下载国家数据包（{source_label}）...");
        send(DownloadProgress::Progress {
            stage: stage.clone(),
            downloaded: 0,
            total: expected_size,
        });

        let mut child = match crate::silent_command("curl")
            .args([
                "-fSL",
                "-C",
                "-",
                "--connect-timeout",
                "8",
                "--speed-limit",
                "10240",
                "--speed-time",
                "12",
                "--max-time",
                "90",
                "-A",
                "TinyProxy/0.1",
                "-o",
            ])
            .arg(&dl_path)
            .arg(&url)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                last_err = format!("调用 curl 失败：{e}");
                continue;
            }
        };

        let mut failed_wait = false;
        let status = loop {
            if cancel.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                let _ = std::fs::remove_file(&dl_path);
                send(DownloadProgress::Cancelled);
                return;
            }
            let downloaded = std::fs::metadata(&dl_path).map(|m| m.len()).unwrap_or(0);
            send(DownloadProgress::Progress {
                stage: stage.clone(),
                downloaded,
                total: expected_size.max(downloaded),
            });
            match child.try_wait() {
                Ok(Some(s)) => break s,
                Ok(None) => std::thread::sleep(Duration::from_millis(150)),
                Err(e) => {
                    let _ = std::fs::remove_file(&dl_path);
                    last_err = format!("监控 GeoIP 下载进程失败：{e}");
                    failed_wait = true;
                    break std::process::ExitStatus::default();
                }
            }
        };

        if failed_wait {
            continue;
        }
        if !status.success() {
            let _ = std::fs::remove_file(&dl_path);
            last_err = format!("从 {source_label} 下载 GeoIP 库失败");
            continue;
        }

        let raw = if is_gzip {
            send(DownloadProgress::Stage("正在解压并校验国家数据库...".to_string()));
            let gz = match std::fs::File::open(&dl_path) {
                Ok(f) => f,
                Err(e) => {
                    let _ = std::fs::remove_file(&dl_path);
                    last_err = e.to_string();
                    continue;
                }
            };
            let mut buf = Vec::new();
            if let Err(e) = flate2::read::GzDecoder::new(gz).read_to_end(&mut buf) {
                let _ = std::fs::remove_file(&dl_path);
                last_err = format!("解压 GeoIP 库失败：{e}");
                continue;
            }
            let _ = std::fs::remove_file(&dl_path);
            buf
        } else {
            send(DownloadProgress::Stage("正在校验国家数据库...".to_string()));
            let data = match std::fs::read(&dl_path) {
                Ok(d) => d,
                Err(e) => {
                    let _ = std::fs::remove_file(&dl_path);
                    last_err = e.to_string();
                    continue;
                }
            };
            let _ = std::fs::remove_file(&dl_path);
            data
        };

        if let Err(e) = maxminddb::Reader::from_source(raw.clone()) {
            last_err = format!("GeoIP 库无效：{e}");
            continue;
        }
        let tmp = dest.with_extension("mmdb.tmp");
        if let Err(e) = std::fs::write(&tmp, &raw).and_then(|_| std::fs::rename(&tmp, &dest)) {
            let _ = std::fs::remove_file(&tmp);
            last_err = format!("保存 GeoIP 库失败：{e}");
            continue;
        }

        send(DownloadProgress::Done(dest));
        return;
    }

    send(DownloadProgress::Failed(last_err));
}

/// Region label for a node server via the local database (DNS
/// resolution + offline lookup). `None` when the database is missing
/// or the address cannot be resolved/located.
pub fn lookup_region(data_dir: &Path, server: &str) -> Option<String> {
    let ip = resolve_server_ip(server)?;
    lookup_region_for_ip(data_dir, ip)
}

/// Region label for an IP via the local database.
pub fn lookup_region_for_ip(data_dir: &Path, ip: IpAddr) -> Option<String> {
    let code = lookup_country_code(&geoip_db_path(data_dir), ip)?;
    Some(country_name_zh(&code).map(str::to_string).unwrap_or(code))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flag_emoji_decodes_country() {
        assert_eq!(
            region_from_name("🇯🇵 东京 01").as_deref(),
            Some("日本 · 东京")
        );
        assert_eq!(region_from_name("🇭🇰 HK-02").as_deref(), Some("香港"));
        assert_eq!(
            region_from_name("🇺🇸 Los Angeles").as_deref(),
            Some("美国 · 洛杉矶")
        );
    }

    #[test]
    fn chinese_country_and_city() {
        assert_eq!(region_from_name("香港专线 01").as_deref(), Some("香港"));
        assert_eq!(
            region_from_name("日本东京 IPLC").as_deref(),
            Some("日本 · 东京")
        );
        assert_eq!(region_from_name("新加坡 03").as_deref(), Some("新加坡"));
        assert_eq!(
            region_from_name("印度尼西亚雅加达").as_deref(),
            Some("印度尼西亚 · 雅加达")
        );
        assert_eq!(region_from_name("印度孟买").as_deref(), Some("印度 · 孟买"));
    }

    #[test]
    fn english_and_abbreviations() {
        assert_eq!(
            region_from_name("JP Tokyo 01").as_deref(),
            Some("日本 · 东京")
        );
        assert_eq!(
            region_from_name("US-LAX-02").as_deref(),
            Some("美国 · 洛杉矶")
        );
        assert_eq!(
            region_from_name("[SG] Singapore").as_deref(),
            Some("新加坡")
        );
        assert_eq!(
            region_from_name("Germany Frankfurt").as_deref(),
            Some("德国 · 法兰克福")
        );
    }

    #[test]
    fn abbreviation_needs_word_boundary() {
        // "AUS" contains "US", "RUST" contains "US": must not match 美国.
        assert_eq!(region_from_name("AUSTIN-node"), None);
        assert_eq!(region_from_name("RUSTY 01"), None);
        assert_eq!(region_from_name("premium node 01"), None);
        assert_eq!(region_from_name("节点 01"), None);
    }

    #[test]
    fn country_code_mapping() {
        assert_eq!(country_name_zh("JP"), Some("日本"));
        assert_eq!(country_name_zh("hk"), Some("香港"));
        assert_eq!(country_name_zh("XX"), None);
    }

    #[test]
    fn dbip_urls_fall_back_to_previous_month() {
        assert_eq!(
            candidate_urls(2026, 12),
            [
                "https://download.db-ip.com/free/dbip-country-lite-2026-12.mmdb.gz".to_string(),
                "https://download.db-ip.com/free/dbip-country-lite-2026-11.mmdb.gz".to_string(),
            ]
        );
        assert_eq!(
            candidate_urls(2027, 1)[1],
            "https://download.db-ip.com/free/dbip-country-lite-2026-12.mmdb.gz"
        );
    }

    #[test]
    fn year_month_from_timestamp() {
        assert_eq!(year_month_utc(0), (1970, 1));
        // 2026-12-19T05:40:00Z
        assert_eq!(year_month_utc(1797658800), (2026, 12));
        // 2027-01-01T00:00:00Z
        assert_eq!(year_month_utc(1798761600), (2027, 1));
    }

    /// Downloads the real DB-IP database and checks a known IP.
    /// Run manually: cargo test -p tinyproxy-core -- --ignored geoip
    #[test]
    #[ignore]
    fn geoip_database_lookup() {
        let dir = std::env::temp_dir().join("tinyproxy-geoip-test");
        let path = ensure_geoip_db(&dir).expect("database downloaded");
        assert!(path.exists());
        // 8.8.8.8 is registered in the US.
        let label = lookup_region(&dir, "8.8.8.8").expect("region found");
        assert_eq!(label, "美国");
    }
}
