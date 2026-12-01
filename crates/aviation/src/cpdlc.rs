//! CPDLC, the controller-pilot messages: FANS 1/A over ARINC 622 and ATN Baseline 1 over the
//! ATN. Both read the same packed bit stream.

pub mod atn;
pub mod fans;

/// Fills each `[placeholder]` of `phrase` with the next value, left to right, so a value that
/// holds a bracket is never taken for a placeholder. One with no value left keeps its name.
fn fill_phrase(phrase: &str, vals: &[String]) -> String {
    let mut out = String::new();
    let mut vi = 0;
    let mut rest = phrase;
    while let Some(i) = rest.find('[') {
        out.push_str(&rest[..i]);
        if let Some(j) = rest[i..].find(']') {
            if let Some(v) = vals.get(vi) {
                out.push_str(v);
            } else {
                out.push_str(&rest[i..=(i + j)]);
            }
            vi += 1;
            rest = &rest[i + j + 1..];
        } else {
            rest = &rest[i..];
            break;
        }
    }
    out.push_str(rest);
    out
}
