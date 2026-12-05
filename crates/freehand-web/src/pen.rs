//! The page's pen, ported from `src/freehand/web/pen.js`.
//!
//! An outline is one closed stroke. [`outline`] reads its absolute `M`, `L`, `Q`, `C` and `Z` path data
//! into points along it; [`Pen`] pairs the two edges from cap to cap with a shortest-rung path and cuts
//! that band at a fraction `k`, so the stroke can grow along itself with a round nib. [`Pen::at`] is the
//! exact path data the page's `freehandPen(path).at(k)` returns. The browser's own measurer is the
//! fallback for path data this reader leaves to it.

use std::sync::OnceLock;

use regex::Regex;

/// The page's default sampling distance along an outline.
pub const STEP: f64 = 0.5;

type Point = [f64; 2];

fn tokens() -> &'static Regex {
    static TOKENS: OnceLock<Regex> = OnceLock::new();
    TOKENS.get_or_init(|| {
        Regex::new(r"[A-Za-z]|-?(?:\d+\.?\d*|\.\d+)(?:e-?\d+)?")
            .expect("the pen's token pattern compiles")
    })
}

/// The page's `outline(d, step)`: points along one closed outline, or `None` when the path data is not
/// the absolute single-outline shape the drawings use.
pub fn outline(d: &str, step: f64) -> Option<Vec<Point>> {
    let tokens: Vec<&str> = tokens().find_iter(d).map(|token| token.as_str()).collect();
    let mut at = 0;
    let mut command = "";
    let mut x = 0.0;
    let mut y = 0.0;
    let mut x0 = 0.0;
    let mut y0 = 0.0;
    let mut fine: Vec<Point> = Vec::new();
    fn number(tokens: &[&str], at: &mut usize) -> f64 {
        let value = tokens
            .get(*at)
            .and_then(|token| token.parse::<f64>().ok())
            .unwrap_or(f64::NAN);
        *at += 1;
        value
    }
    while at < tokens.len() {
        if tokens[at].len() == 1
            && tokens[at]
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic())
        {
            command = tokens[at];
            at += 1;
        }
        match command {
            "M" => {
                if !fine.is_empty() {
                    return None;
                }
                x = number(&tokens, &mut at);
                y = number(&tokens, &mut at);
                x0 = x;
                y0 = y;
                fine.push([x, y]);
                command = "L";
            }
            "L" => {
                x = number(&tokens, &mut at);
                y = number(&tokens, &mut at);
                fine.push([x, y]);
            }
            "Q" | "C" => {
                let controls: Vec<Point> = if command == "Q" {
                    vec![[number(&tokens, &mut at), number(&tokens, &mut at)]]
                } else {
                    vec![
                        [number(&tokens, &mut at), number(&tokens, &mut at)],
                        [number(&tokens, &mut at), number(&tokens, &mut at)],
                    ]
                };
                let ex = number(&tokens, &mut at);
                let ey = number(&tokens, &mut at);
                let mut points = Vec::with_capacity(controls.len() + 2);
                points.push([x, y]);
                points.extend(controls);
                points.push([ex, ey]);
                for index in 1..=16 {
                    let mut curve = points.clone();
                    let t = index as f64 / 16.0;
                    while curve.len() > 1 {
                        let next: Vec<Point> = curve
                            .windows(2)
                            .map(|pair| {
                                [
                                    pair[0][0] + (pair[1][0] - pair[0][0]) * t,
                                    pair[0][1] + (pair[1][1] - pair[0][1]) * t,
                                ]
                            })
                            .collect();
                        curve = next;
                    }
                    fine.push(curve[0]);
                }
                x = ex;
                y = ey;
            }
            "Z" | "z" => {
                fine.push([x0, y0]);
                x = x0;
                y = y0;
                command = "";
            }
            _ => return None,
        }
    }
    if fine.len() < 3 {
        return None;
    }
    let mut lengths = vec![0.0];
    for index in 1..fine.len() {
        lengths.push(
            lengths[index - 1]
                + (fine[index][0] - fine[index - 1][0]).hypot(fine[index][1] - fine[index - 1][1]),
        );
    }
    let total = *lengths.last()?;
    if step <= 0.0 || !step.is_finite() || !total.is_finite() {
        return None;
    }
    let count = ((total / step).ceil() as usize).max(8);
    let mut points = Vec::with_capacity(count);
    let mut j = 1;
    for index in 0..count {
        let want = index as f64 * total / count as f64;
        while j < lengths.len() - 1 && lengths[j] < want {
            j += 1;
        }
        let span = lengths[j] - lengths[j - 1];
        let k = if span == 0.0 {
            0.0
        } else {
            (want - lengths[j - 1]) / span
        };
        points.push([
            fine[j - 1][0] + (fine[j][0] - fine[j - 1][0]) * k,
            fine[j - 1][1] + (fine[j][1] - fine[j - 1][1]) * k,
        ]);
    }
    Some(points)
}

/// The page's `freehandPen(path)` value: the stroke's length and its path data at a fraction.
#[derive(Clone, Debug, PartialEq)]
pub struct Pen {
    whole: String,
    a: Vec<Point>,
    b: Vec<Point>,
    steps: Vec<(usize, usize)>,
    cumulative: Vec<f64>,
    total: f64,
    sweep: u8,
}

impl Pen {
    /// Builds the stroke from the outline's points. `whole` is returned unchanged at `k >= 1`.
    pub fn new(points: &[Point], whole: &str) -> Option<Pen> {
        if points.len() < 2 {
            return None;
        }
        let mut left = 0;
        let mut right = 0;
        for (index, point) in points.iter().enumerate() {
            if point[0] < points[left][0] {
                left = index;
            }
            if point[0] > points[right][0] {
                right = index;
            }
        }
        let mut a = Vec::new();
        let mut index = left;
        loop {
            a.push(points[index]);
            if index == right {
                break;
            }
            index = (index + 1) % points.len();
        }
        let mut b = Vec::new();
        index = left;
        loop {
            b.push(points[index]);
            if index == right {
                break;
            }
            index = (index + points.len() - 1) % points.len();
        }
        let n = a.len();
        let m = b.len();
        let mut distances = vec![0.0; n * m];
        for i in 0..n {
            for j in 0..m {
                let best = if i == 0 && j == 0 {
                    0.0
                } else {
                    let up = if i > 0 {
                        distances[(i - 1) * m + j]
                    } else {
                        f64::INFINITY
                    };
                    let left = if j > 0 {
                        distances[i * m + j - 1]
                    } else {
                        f64::INFINITY
                    };
                    let corner = if i > 0 && j > 0 {
                        distances[(i - 1) * m + j - 1]
                    } else {
                        f64::INFINITY
                    };
                    up.min(left).min(corner)
                };
                distances[i * m + j] = (a[i][0] - b[j][0]).hypot(a[i][1] - b[j][1]) + best;
            }
        }
        let mut steps = Vec::new();
        let (mut i, mut j) = (n - 1, m - 1);
        loop {
            steps.push((i, j));
            if i == 0 && j == 0 {
                break;
            }
            let up = if i > 0 {
                distances[(i - 1) * m + j]
            } else {
                f64::INFINITY
            };
            let left = if j > 0 {
                distances[i * m + j - 1]
            } else {
                f64::INFINITY
            };
            let corner = if i > 0 && j > 0 {
                distances[(i - 1) * m + j - 1]
            } else {
                f64::INFINITY
            };
            if corner <= up && corner <= left {
                i -= 1;
                j -= 1;
            } else if up <= left {
                i -= 1;
            } else {
                j -= 1;
            }
        }
        steps.reverse();
        let mut cumulative = vec![0.0];
        let mut turn = 0.0;
        for index in 1..steps.len() {
            let (i0, j0) = steps[index - 1];
            let (i1, j1) = steps[index];
            let dx = a[i1][0] + b[j1][0] - a[i0][0] - b[j0][0];
            let dy = a[i1][1] + b[j1][1] - a[i0][1] - b[j0][1];
            let moved = dx.hypot(dy) / 2.0;
            cumulative.push(cumulative[index - 1] + moved);
            let quad = [a[i0], a[i1], b[j1], b[j0]];
            for v in 0..4 {
                turn += quad[v][0] * quad[(v + 1) % 4][1] - quad[(v + 1) % 4][0] * quad[v][1];
            }
        }
        let total = *cumulative.last()?;
        Some(Pen {
            whole: whole.to_owned(),
            a,
            b,
            steps,
            cumulative,
            total,
            sweep: if turn > 0.0 { 1 } else { 0 },
        })
    }

    pub fn length(&self) -> f64 {
        self.total
    }

    /// The stroke written to `k`, with the leading edge as a half circle (a round nib).
    pub fn at(&self, k: f64) -> String {
        if k >= 1.0 {
            return self.whole.clone();
        }
        if k <= 0.0 {
            return String::new();
        }
        let target = k * self.total;
        let mut low = 0;
        let mut high = self.cumulative.len() - 1;
        while low < high {
            let mid = (low + high) / 2;
            if self.cumulative[mid] < target {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        let (i, j) = self.steps[low];
        let radius = format!(
            "{:.2}",
            (self.a[i][0] - self.b[j][0]).hypot(self.a[i][1] - self.b[j][1]) / 2.0
        );
        let mut out = String::from("M");
        for (index, point) in self.a[..=i].iter().enumerate() {
            if index > 0 {
                out.push('L');
            }
            out.push_str(&format!("{:.2} {:.2}", point[0], point[1]));
        }
        out.push_str(&format!("A{radius} {radius} 0 0 {} ", self.sweep));
        let start = self.b.len() - 1 - j;
        for (index, point) in self.b[start..].iter().rev().enumerate() {
            if index > 0 {
                out.push('L');
            }
            out.push_str(&format!("{:.2} {:.2}", point[0], point[1]));
        }
        out.push('Z');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SQUARE: &str = "M0 0L10 0L10 10L0 10Z";

    #[test]
    fn a_square_reads_into_points_around_its_outline() {
        let points = outline(SQUARE, 0.5).expect("one closed outline");
        assert!(points.len() >= 8);
        assert!(
            points.iter().all(|point| {
                (0.0..=10.0).contains(&point[0]) && (0.0..=10.0).contains(&point[1])
            })
        );
        assert_eq!(points[0], [0.0, 0.0]);
    }

    #[test]
    fn a_stroke_starts_empty_grows_and_ends_as_the_whole_outline() {
        let points = outline(SQUARE, 0.5).unwrap();
        let pen = Pen::new(&points, SQUARE).unwrap();
        assert!(pen.length() > 0.0);
        assert_eq!(pen.at(0.0), "");
        assert_eq!(pen.at(1.0), SQUARE);
        let half = pen.at(0.5);
        assert!(half.starts_with('M'), "{half}");
        assert!(half.contains('A'), "the nib is an arc: {half}");
        assert!(half.ends_with('Z'));
        assert!(!pen.at(0.25).is_empty());
    }

    #[test]
    fn curves_are_smoothed_into_the_outline_and_bad_data_is_left_to_the_browser() {
        let curved = "M0 0C0 10 10 10 10 0L0 0Z";
        let points = outline(curved, 0.5).expect("an absolute cubic");
        assert!(points.iter().any(|point| point[1] > 5.0));
        assert!(
            outline("M0 0L1 1M2 2L3 3", 0.5).is_none(),
            "one outline only"
        );
        assert!(outline("M0 0l10 0l0 10z", 0.5).is_none(), "relative data");
        assert!(
            outline(SQUARE, 0.0).is_none(),
            "a zero step cannot be sampled"
        );
        assert!(outline("M0 0", 0.5).is_none());
    }

    #[test]
    fn a_degenerate_zero_length_outline_does_not_panic() {
        let points = outline("M0 0L0 0L0 0Z", 0.5).unwrap();
        let pen = Pen::new(&points, "M0 0L0 0L0 0Z").unwrap();
        assert_eq!(pen.length(), 0.0);
        assert_eq!(pen.at(1.0), "M0 0L0 0L0 0Z");
    }

    #[test]
    fn the_same_outline_and_step_are_stable() {
        let first = outline(SQUARE, 0.35).unwrap();
        let second = outline(SQUARE, 0.35).unwrap();
        assert_eq!(first, second);
        let pen = Pen::new(&first, SQUARE).unwrap();
        assert_eq!(pen.at(0.4), Pen::new(&second, SQUARE).unwrap().at(0.4));
    }
}
