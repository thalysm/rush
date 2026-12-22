// Gera src/unicode/scripts.rs: scripts (`\p{Script=...}`) e as extensões
// (`\p{Script_Extensions=...}`), mais as propriedades binárias, a partir dos dados do ICU que vêm no Node.
// Uso: node tools/gen_scripts.js  (a partir de crates/rush-js)
'use strict';
const fs = require('fs');

// Nome longo e curto (PropertyValueAliases.txt); o Node confere cada par.
const NAMES = `Adlam Adlm|Ahom Ahom|Anatolian_Hieroglyphs Hluw|Arabic Arab|Armenian Armn|Avestan Avst|Balinese Bali|Bamum Bamu|Bassa_Vah Bass|Batak Batk|Bengali Beng|Bhaiksuki Bhks|Bopomofo Bopo|Brahmi Brah|Braille Brai|Buginese Bugi|Buhid Buhd|Canadian_Aboriginal Cans|Carian Cari|Caucasian_Albanian Aghb|Chakma Cakm|Cham Cham|Cherokee Cher|Chorasmian Chrs|Common Zyyy|Coptic Copt|Cuneiform Xsux|Cypriot Cprt|Cypro_Minoan Cpmn|Cyrillic Cyrl|Deseret Dsrt|Devanagari Deva|Dives_Akuru Diak|Dogra Dogr|Duployan Dupl|Egyptian_Hieroglyphs Egyp|Elbasan Elba|Elymaic Elym|Ethiopic Ethi|Garay Gara|Georgian Geor|Glagolitic Glag|Gothic Goth|Grantha Gran|Greek Grek|Gujarati Gujr|Gunjala_Gondi Gong|Gurmukhi Guru|Gurung_Khema Gukh|Han Hani|Hangul Hang|Hanifi_Rohingya Rohg|Hanunoo Hano|Hatran Hatr|Hebrew Hebr|Hiragana Hira|Imperial_Aramaic Armi|Inherited Zinh|Inscriptional_Pahlavi Phli|Inscriptional_Parthian Prti|Javanese Java|Kaithi Kthi|Kannada Knda|Katakana Kana|Kawi Kawi|Kayah_Li Kali|Kharoshthi Khar|Khitan_Small_Script Kits|Khmer Khmr|Khojki Khoj|Khudawadi Sind|Kirat_Rai Krai|Lao Laoo|Latin Latn|Lepcha Lepc|Limbu Limb|Linear_A Lina|Linear_B Linb|Lisu Lisu|Lycian Lyci|Lydian Lydi|Mahajani Mahj|Makasar Maka|Malayalam Mlym|Mandaic Mand|Manichaean Mani|Marchen Marc|Masaram_Gondi Gonm|Medefaidrin Medf|Meetei_Mayek Mtei|Mende_Kikakui Mend|Meroitic_Cursive Merc|Meroitic_Hieroglyphs Mero|Miao Plrd|Modi Modi|Mongolian Mong|Mro Mroo|Multani Mult|Myanmar Mymr|Nabataean Nbat|Nag_Mundari Nagm|Nandinagari Nand|New_Tai_Lue Talu|Newa Newa|Nko Nkoo|Nushu Nshu|Nyiakeng_Puachue_Hmong Hmnp|Ogham Ogam|Ol_Chiki Olck|Ol_Onal Onao|Old_Hungarian Hung|Old_Italic Ital|Old_North_Arabian Narb|Old_Permic Perm|Old_Persian Xpeo|Old_Sogdian Sogo|Old_South_Arabian Sarb|Old_Turkic Orkh|Old_Uyghur Ougr|Oriya Orya|Osage Osge|Osmanya Osma|Pahawh_Hmong Hmng|Palmyrene Palm|Pau_Cin_Hau Pauc|Phags_Pa Phag|Phoenician Phnx|Psalter_Pahlavi Phlp|Rejang Rjng|Runic Runr|Samaritan Samr|Saurashtra Saur|Sharada Shrd|Shavian Shaw|Siddham Sidd|SignWriting Sgnw|Sinhala Sinh|Sogdian Sogd|Sora_Sompeng Sora|Soyombo Soyo|Sundanese Sund|Sunuwar Sunu|Syloti_Nagri Sylo|Syriac Syrc|Tagalog Tglg|Tagbanwa Tagb|Tai_Le Tale|Tai_Tham Lana|Tai_Viet Tavt|Takri Takr|Tamil Taml|Tangsa Tnsa|Tangut Tang|Telugu Telu|Thaana Thaa|Thai Thai|Tibetan Tibt|Tifinagh Tfng|Tirhuta Tirh|Todhri Todr|Toto Toto|Tulu_Tigalari Tutg|Ugaritic Ugar|Vai Vaii|Vithkuqi Vith|Wancho Wcho|Warang_Citi Wara|Yezidi Yezi|Yi Yiii|Zanabazar_Square Zanb`
  .split('|').map((s) => s.split(' '));

// Propriedades binárias que a biblioteca padrão do Rust não tem.
const BINARY = `ASCII_Hex_Digit AHex|Bidi_Control Bidi_C|Bidi_Mirrored Bidi_M|Case_Ignorable CI|Cased Cased|Changes_When_Casefolded CWCF|Changes_When_Casemapped CWCM|Changes_When_Lowercased CWL|Changes_When_NFKC_Casefolded CWKCF|Changes_When_Titlecased CWT|Changes_When_Uppercased CWU|Dash Dash|Default_Ignorable_Code_Point DI|Deprecated Dep|Diacritic Dia|Emoji Emoji|Emoji_Component EComp|Emoji_Modifier EMod|Emoji_Modifier_Base EBase|Emoji_Presentation EPres|Extended_Pictographic ExtPict|Extender Ext|Grapheme_Base Gr_Base|Grapheme_Extend Gr_Ext|Hex_Digit Hex|IDS_Binary_Operator IDSB|IDS_Trinary_Operator IDST|ID_Continue IDC|ID_Start IDS|Ideographic Ideo|Join_Control Join_C|Logical_Order_Exception LOE|Math Math|Noncharacter_Code_Point NChar|Pattern_Syntax Pat_Syn|Pattern_White_Space Pat_WS|Quotation_Mark QMark|Radical Radical|Regional_Indicator RI|Sentence_Terminal STerm|Soft_Dotted SD|Terminal_Punctuation Term|Unified_Ideograph UIdeo|Variation_Selector VS|XID_Continue XIDC|XID_Start XIDS`
  .split('|').map((s) => s.split(' '));

const MAX = 0x110000;
const text = [];
for (let c = 0; c < MAX; c++) text.push(String.fromCodePoint(c));

function members(prop, name) {
  const re = new RegExp(`^\\p{${prop ? prop + '=' : ''}${name}}$`, 'u');
  const out = new Uint8Array(MAX);
  for (let c = 0; c < MAX; c++) if (re.test(text[c])) out[c] = 1;
  return out;
}
function ranges(test) {
  const out = [];
  for (let c = 0; c < MAX; c++) {
    if (!test(c)) continue;
    const a = c;
    while (c + 1 < MAX && test(c + 1)) c++;
    out.push([a, c]);
  }
  return out;
}

const script = new Uint8Array(MAX).fill(255);
const lost = new Uint8Array(MAX);
const extra = [];
NAMES.forEach(([long, short], i) => {
  const sc = members('Script', long);
  const alias = members('Script', short);
  if (Buffer.compare(Buffer.from(sc), Buffer.from(alias))) throw new Error(`${long} != ${short}`);
  const scx = members('Script_Extensions', long);
  for (let c = 0; c < MAX; c++) {
    if (sc[c]) script[c] = i;
    if (sc[c] && !scx[c]) lost[c] = 1;
  }
  for (const [a, b] of ranges((c) => scx[c] && !sc[c])) extra.push([i, a, b]);
});
const rows = [];
for (let c = 0; c < MAX; c++) {
  const s = script[c];
  if (s === 255) continue;
  const a = c;
  while (c + 1 < MAX && script[c + 1] === s) c++;
  rows.push([a, c, s]);
}

const binary = BINARY.map(([long, short]) => {
  const a = members('', long);
  if (Buffer.compare(Buffer.from(a), Buffer.from(members('', short)))) throw new Error(long);
  return [long, short, ranges((c) => a[c])];
});

const list = (items, per) => {
  const lines = [];
  for (let i = 0; i < items.length; i += per) lines.push('    ' + items.slice(i, i + per).join(', ') + ',');
  return lines.join('\n');
};
const tuple = (r) => `(${r.join(', ')})`;
const none = ranges((c) => lost[c]);
const rs = `//! Scripts do Unicode ${process.versions.unicode}, gerados por tools/gen_scripts.js.
//! Não edite à mão.

/// Nome longo e curto.
pub(crate) const NAMES: [(&str, &str); ${NAMES.length}] = [
${list(NAMES.map(([a, b]) => `("${a}", "${b}")`), 4)}
];

/// (início, fim, script), em ordem.
#[rustfmt::skip]
pub(crate) static RANGES: [(u32, u32, u8); ${rows.length}] = [
${list(rows.map(tuple), 6)}
];

/// Caracteres cujas extensões não têm o próprio script (quase sempre
/// \`Common\` ou \`Inherited\` usados só em alguns).
#[rustfmt::skip]
pub(crate) static LOST: [(u32, u32); ${none.length}] = [
${list(none.map(tuple), 8)}
];

/// (script, início, fim) das extensões além do próprio script.
#[rustfmt::skip]
pub(crate) static EXTRA: [(u8, u32, u32); ${extra.length}] = [
${list(extra.map(tuple), 6)}
];

/// Propriedades binárias: nome longo, nome curto e faixas.
#[rustfmt::skip]
#[allow(clippy::type_complexity)]
pub(crate) static BINARY: [(&str, &str, &[(u32, u32)]); ${binary.length}] = [
${binary.map(([a, b, r]) => `    ("${a}", "${b}", &[\n${list(r.map(tuple), 8)}\n    ]),`).join('\n')}
];
`;
fs.writeFileSync('src/unicode/scripts.rs', rs);
console.log(NAMES.length, 'scripts,', rows.length, 'faixas,', none.length, 'perdidas,', extra.length, 'extras,', binary.reduce((n, b) => n + b[2].length, 0), 'faixas binárias');
