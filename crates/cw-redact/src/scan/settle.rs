//! Keep the end of a value visible next to its marker.

use crate::Finding;
use crate::rule::ends;

// A match can cover the character that ends another value. The marker then hides
// that end, and masking the output again would take the text after the marker as
// the value. Mask on to the next character that ends the value instead.
pub(crate) fn settle(text: &str, hits: &mut [Finding]) {
    hits.sort_by_key(|hit| hit.span.start);
    let mut next = 0;
    while let Some(start) = hits.get(next).map(|hit| hit.span.start) {
        let count = hits[next..].partition_point(|hit| hit.span.start == start);
        let values = next..next + count;
        // The union of overlapping matches, as `merge` forms it.
        let mut end = start + 1;
        next = absorb(hits, next, &mut end, false);
        // No letter ends a value, so this skips only the other rules.
        let Some(value) = values.clone().find(|&at| !ends(&hits[at].id, 'x')) else {
            continue;
        };
        let union = end;
        loop {
            let rest = &text[end..];
            end += rest
                .find(|ch| hits[values.clone()].iter().all(|hit| ends(&hit.id, ch)))
                .unwrap_or(rest.len());
            let after = absorb(hits, next, &mut end, true);
            if after == next {
                break;
            }
            next = after;
        }
        if end > union {
            hits[value].span.end = end;
        }
    }
}

// Extend `end` over each match that starts before it, or also at it.
fn absorb(hits: &[Finding], mut next: usize, end: &mut usize, touching: bool) -> usize {
    while let Some(hit) = hits.get(next)
        && (hit.span.start < *end || touching && hit.span.start == *end)
    {
        *end = hit.span.end.max(*end);
        next += 1;
    }
    next
}
