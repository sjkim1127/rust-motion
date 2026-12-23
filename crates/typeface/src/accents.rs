//! Letters with accents: a letter plus one or more marks.

use crate::outline::Vec2;
use crate::pen::{Path, Pen, CAP, DESC, OVER, X};
use crate::{cyrillic, greek, latin};

/// Accented letters separated by spaces: the letter, its base and its marks from the inside out,
/// in the notation of [`mark`]. These are the canonical decompositions in Unicode.
const LETTERS: &str = concat!(
    "ÀA` ÁA' ÂA^ ÃA~ ÄA: ÅAo ÇC, ÈE` ÉE' ÊE^ ËE: ÌI` ÍI' ÎI^ ÏI: ÑN~ ÒO` ÓO' ÔO^ ÕO~ ÖO: ÙU` ",
    "ÚU' ÛU^ ÜU: ÝY' àa` áa' âa^ ãa~ äa: åao çc, èe` ée' êe^ ëe: ìi` íi' îi^ ïi: ñn~ òo` óo' ",
    "ôo^ õo~ öo: ùu` úu' ûu^ üu: ýy' ÿy: ĀA- āa- ĂA( ăa( ĄA; ąa; ĆC' ćc' ĈC^ ĉc^ ĊC. ċc. ČCv ",
    "čcv ĎDv ďdv ĒE- ēe- ĔE( ĕe( ĖE. ėe. ĘE; ęe; ĚEv ěev ĜG^ ĝg^ ĞG( ğg( ĠG. ġg. ĢG, ģg, ĤH^ ",
    "ĥh^ ĨI~ ĩi~ ĪI- īi- ĬI( ĭi( ĮI; įi; İI. ĴJ^ ĵj^ ĶK, ķk, ĹL' ĺl' ĻL, ļl, ĽLv ľlv ŃN' ńn' ",
    "ŅN, ņn, ŇNv ňnv ŌO- ōo- ŎO( ŏo( ŐO\" őo\" ŔR' ŕr' ŖR, ŗr, ŘRv řrv ŚS' śs' ŜS^ ŝs^ ŞS, şs, ",
    "ŠSv šsv ŢT, ţt, ŤTv ťtv ŨU~ ũu~ ŪU- ūu- ŬU( ŭu( ŮUo ůuo ŰU\" űu\" ŲU; ųu; ŴW^ ŵw^ ŶY^ ŷy^ ",
    "ŸY: ŹZ' źz' ŻZ. żz. ŽZv žzv ƠO+ ơo+ ƯU+ ưu+ ǍAv ǎav ǏIv ǐiv ǑOv ǒov ǓUv ǔuv ǕU:- ǖu:- ǗU:' ",
    "ǘu:' ǙU:v ǚu:v ǛU:` ǜu:` ǞA:- ǟa:- ǠA.- ǡa.- ǢÆ- ǣæ- ǦGv ǧgv ǨKv ǩkv ǪO; ǫo; ǬO;- ǭo;- ǰjv ",
    "ǴG' ǵg' ǸN` ǹn` ǺAo' ǻao' ǼÆ' ǽæ' ǾØ' ǿø' ȘS< șs< ȚT< țt< ȞHv ȟhv ȦA. ȧa. ȨE, ȩe, ȪO:- ",
    "ȫo:- ȬO~- ȭo~- ȮO. ȯo. ȰO.- ȱo.- ȲY- ȳy- ḂB. ḃb. ḄB_ ḅb_ ḈC,' ḉc,' ḊD. ḋd. ḌD_ ḍd_ ḐD, ḑd, ",
    "ḔE-` ḕe-` ḖE-' ḗe-' ḜE,( ḝe,( ḞF. ḟf. ḠG- ḡg- ḢH. ḣh. ḤH_ ḥh_ ḦH: ḧh: ḨH, ḩh, ḮI:' ḯi:' ",
    "ḰK' ḱk' ḲK_ ḳk_ ḶL_ ḷl_ ḸL_- ḹl_- ḾM' ḿm' ṀM. ṁm. ṂM_ ṃm_ ṄN. ṅn. ṆN_ ṇn_ ṌO~' ṍo~' ṎO~: ",
    "ṏo~: ṐO-` ṑo-` ṒO-' ṓo-' ṔP' ṕp' ṖP. ṗp. ṘR. ṙr. ṚR_ ṛr_ ṜR_- ṝr_- ṠS. ṡs. ṢS_ ṣs_ ṤS'. ",
    "ṥs'. ṦSv. ṧsv. ṨS_. ṩs_. ṪT. ṫt. ṬT_ ṭt_ ṸU~' ṹu~' ṺU-: ṻu-: ṼV~ ṽv~ ṾV_ ṿv_ ẀW` ẁw` ẂW' ",
    "ẃw' ẄW: ẅw: ẆW. ẇw. ẈW_ ẉw_ ẊX. ẋx. ẌX: ẍx: ẎY. ẏy. ẐZ^ ẑz^ ẒZ_ ẓz_ ẗt: ẘwo ẙyo ẛſ. ẠA_ ",
    "ạa_ ẢA? ảa? ẤA^' ấa^' ẦA^` ầa^` ẨA^? ẩa^? ẪA^~ ẫa^~ ẬA_^ ậa_^ ẮA(' ắa(' ẰA(` ằa(` ẲA(? ",
    "ẳa(? ẴA(~ ẵa(~ ẶA_( ặa_( ẸE_ ẹe_ ẺE? ẻe? ẼE~ ẽe~ ẾE^' ếe^' ỀE^` ềe^` ỂE^? ểe^? ỄE^~ ễe^~ ",
    "ỆE_^ ệe_^ ỈI? ỉi? ỊI_ ịi_ ỌO_ ọo_ ỎO? ỏo? ỐO^' ốo^' ỒO^` ồo^` ỔO^? ổo^? ỖO^~ ỗo^~ ỘO_^ ",
    "ộo_^ ỚO+' ớo+' ỜO+` ờo+` ỞO+? ởo+? ỠO+~ ỡo+~ ỢO+_ ợo+_ ỤU_ ụu_ ỦU? ủu? ỨU+' ứu+' ỪU+` ừu+` ",
    "ỬU+? ửu+? ỮU+~ ữu+~ ỰU+_ ựu+_ ỲY` ỳy` ỴY_ ỵy_ ỶY? ỷy? ỸY~ ỹy~ ΆΑ' ΈΕ' ΉΗ' ΊΙ' ΌΟ' ΎΥ' ΏΩ' ",
    "ΐι:' ΪΙ: ΫΥ: άα' έε' ήη' ίι' ΰυ:' ϊι: ϋυ: όο' ύυ' ώω' ЀЕ` ЁЕ: ЃГ' ЇІ: ЌК' ЍИ` ЎУ( ЙИ( йи( ",
    "ѐе` ёе: ѓг' їі: ќк' ѝи` ўу( ",
);

/// Combining characters and their notation.
const COMBINING: [(char, char); 17] = [
    ('\u{300}', '`'),
    ('\u{301}', '\''),
    ('\u{302}', '^'),
    ('\u{303}', '~'),
    ('\u{304}', '-'),
    ('\u{306}', '('),
    ('\u{307}', '.'),
    ('\u{308}', ':'),
    ('\u{309}', '?'),
    ('\u{30A}', 'o'),
    ('\u{30B}', '"'),
    ('\u{30C}', 'v'),
    ('\u{31B}', '+'),
    ('\u{323}', '_'),
    ('\u{326}', '<'),
    ('\u{327}', ','),
    ('\u{328}', ';'),
];

/// Bottom of the marks above a small letter.
const ABOVE: f64 = 612.0;
/// Distance between marks on top of each other.
const STACK: f64 = 150.0;

/// Every accented letter with a function that draws it and returns its advance width.
pub(crate) fn letters() -> impl Iterator<Item = (char, impl Fn(&mut Pen) -> u16)> {
    LETTERS.split_whitespace().filter_map(|entry| {
        let mut characters = entry.chars();
        let (letter, base) = (characters.next()?, characters.next()?);
        let marks = characters.as_str();
        Some((letter, move |pen: &mut Pen| draw(base, marks, pen)))
    })
}

/// Marks that join the letter before them when no accented letter exists.
pub(crate) fn combining() -> impl Iterator<Item = (char, impl Fn(&mut Pen) -> u16)> {
    COMBINING.into_iter().map(|(character, notation)| {
        let draw = move |pen: &mut Pen| {
            mark(notation, pen, (-290.0, 0.0));
            0
        };
        (character, draw)
    })
}

fn draw(base: char, marks: &str, pen: &mut Pen) -> u16 {
    let above = |mark: char| !",;_<+".contains(mark);
    let shown = match base {
        'i' | 'і' if marks.contains(above) => 'ı',
        'j' if marks.contains(above) => 'ȷ',
        _ => base,
    };
    if matches!(base, 'Α'..='Ω') && marks == "'" {
        // Greek capitals have the accent on their left.
        const ROOM: f64 = 130.0;
        let mut advance = 0;
        pen.scaled(1.0, 1.0, (ROOM, 0.0), |pen| {
            advance = greek::draw(base, pen)
        });
        let left = pen.out.bounds().map_or(ROOM, |bounds| bounds[0]);
        mark('\'', pen, (left - 62.0, -40.0));
        return advance + ROOM as u16;
    }
    let mut advance = draw_base(shown, pen);
    let Some([left, _, right, top]) = pen.out.bounds() else {
        return advance;
    };
    let middle = (left + right) / 2.0;
    let raise = if top > X + 2.0 * OVER { CAP - X } else { 0.0 };
    let mut level = 0.0;
    for notation in marks.chars() {
        match notation {
            // The caron of tall letters looks like an apostrophe.
            'v' if matches!(base, 'd' | 't' | 'l' | 'L') => {
                let x = match base {
                    'L' => 330.0,
                    't' => right + 62.0,
                    _ => right + 90.0,
                };
                pen.slants([((x, CAP + 46.0), (x - 35.0, CAP - 130.0))]);
                if base != 'L' {
                    advance += 60;
                }
            }
            ',' if base == 'g' => mark('<', pen, (middle, 870.0)),
            ',' if "DGKLNRdklnr".contains(base) => mark('<', pen, (middle, 0.0)),
            ',' | '_' | '<' => mark(notation, pen, (middle, 0.0)),
            ';' => mark(notation, pen, (right - 95.0, 0.0)),
            '+' => {
                horn(pen, right, top);
                // On u the horn starts at the edge of the letter.
                if matches!(base, 'u' | 'U') {
                    advance += 50;
                }
            }
            // On b, d, h, k and l the mark sits over the tall stem.
            _ => {
                let x = if matches!(base, 'h' | 'k' | 'b') {
                    left + pen.stem / 2.0
                } else {
                    middle
                };
                mark(notation, pen, (x, raise + level));
                level += STACK;
            }
        }
    }
    advance
}

fn draw_base(base: char, pen: &mut Pen) -> u16 {
    match base {
        'ȷ' => {
            latin::j_shape(pen, 129.5);
            258
        }
        _ if greek::CHARACTERS.contains(base) => greek::draw(base, pen),
        _ if cyrillic::CHARACTERS.contains(base) => cyrillic::draw(base, pen),
        _ => latin::draw(base, pen),
    }
}

/// The horn of ơ and ư at the top right of a letter.
fn horn(pen: &mut Pen, right: f64, top: f64) {
    let x = right - pen.stem * 0.6;
    pen.stroke(&Path::from(x - 30.0, top - 95.0).curve(
        (x + 50.0, top - 95.0),
        (x + 90.0, top - 40.0),
        (x + 80.0, top + 60.0),
    ));
}

/// Draw a mark for a small letter with its middle at the given x coordinate.
pub(crate) fn mark(notation: char, pen: &mut Pen, (x, raise): Vec2) {
    let share = if notation == '-' { 1.0 } else { 0.5 };
    pen.lighter(share, |pen| draw_mark(notation, pen, (x, raise)));
}

fn draw_mark(notation: char, pen: &mut Pen, place: Vec2) {
    pen.scaled(1.0, 0.85, place, |p| {
        let b = p.bar / 2.0;
        match notation {
            '\'' => p.slants([((-38.0, ABOVE), (42.0, 770.0))]),
            '`' => p.slants([((38.0, ABOVE), (-42.0, 770.0))]),
            '"' => p.slants([
                ((-105.0, ABOVE), (-40.0, 770.0)),
                ((45.0, ABOVE), (110.0, 770.0)),
            ]),
            '^' => p.slants([
                ((-112.0, ABOVE), (-14.0, 755.0)),
                ((112.0, ABOVE), (14.0, 755.0)),
            ]),
            'v' => p.slants([
                ((-112.0, 755.0), (-14.0, ABOVE)),
                ((112.0, 755.0), (14.0, ABOVE)),
            ]),
            '~' => p.stroke(
                &Path::from(-135.0, 635.0)
                    .curve((-105.0, 735.0), (-50.0, 725.0), (0.0, 685.0))
                    .curve((50.0, 645.0), (105.0, 635.0), (135.0, 735.0)),
            ),
            '-' => p.bars(-125.0, 125.0, [640.0]),
            '(' => p.stroke(&p.arc([-130.0, ABOVE, 130.0, 890.0], 2.05, 3.95)),
            '.' => p.dot(0.0, 630.0),
            ':' => {
                p.dot(-92.0, 630.0);
                p.dot(92.0, 630.0);
            }
            'o' => p.ring(-90.0, 590.0, 90.0, 770.0),
            '?' => p.stroke(&p.arc([-85.0, 660.0, 75.0, 800.0], 1.7, 0.0).curve(
                (45.0, 690.0),
                (0.0, 680.0),
                (0.0, 600.0),
            )),
            '_' => p.dot(0.0, -80.0 - p.dot_size()),
            '<' => p.slants([((14.0, -65.0), (-30.0, -235.0))]),
            ',' => {
                p.stems([-p.stem / 2.0], -90.0, 10.0);
                p.stroke(
                    &Path::from(-p.stem / 2.0, -90.0 + b)
                        .line(5.0, -90.0 + b)
                        .curve((115.0, -90.0 + b), (115.0, DESC + b), (0.0, DESC + b))
                        .line(-75.0, DESC + b),
                );
            }
            // Ogonek
            _ => p.stroke(
                &Path::from(50.0, 20.0)
                    .curve((-60.0, -60.0), (-80.0, -205.0), (30.0, -205.0))
                    .line(75.0, -205.0),
            ),
        }
    });
}
