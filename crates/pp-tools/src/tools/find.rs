//! Bounded literal retrieval followed by optional tool-free reranking.
use super::*;
use candidates::{Policy, clip, paths_schema};
use std::collections::BTreeSet;
pub(super) type Ranker = Box<dyn Fn(&str, &CancellationToken) -> Result<String> + Send + Sync>;

pub(super) fn definition() -> FunctionObject {
    tool_def(
        "find",
        "Locate behavior in workspace code. Supply concrete identifiers or English search terms as keywords. Local literal candidates may be reranked by FAST. Use glob for filenames.",
        object_schema(
            json!({
                "query":{"type":"string","minLength":1},"keywords":{"type":"array","maxItems":12,"items":{"type":"string","minLength":1}},
                "paths":paths_schema(),"limit":{"type":"integer","minimum":1,"maximum":30}
            }),
            &["query"],
        ),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    query: String,
    #[serde(default)]
    keywords: Vec<String>,
    limit: Option<usize>,
    #[serde(default, rename = "paths")]
    _paths: Vec<String>,
}
fn ranking(
    ranker: &Ranker,
    query: &str,
    items: &[Value],
    token: &CancellationToken,
) -> Result<Vec<usize>> {
    let prompt = json!({"query":query,"candidates":items}).to_string();
    ensure!(prompt.len() <= 6000, "budget");
    let response = ranker(&prompt, token)?;
    let order: Vec<usize> = serde_json::from_str(response.trim())?;
    ensure!(
        order.len() == items.len()
            && order
                .iter()
                .copied()
                .collect::<BTreeSet<_>>()
                .into_iter()
                .eq(0..items.len()),
        "invalid_order"
    );
    Ok(order)
}
impl Tools {
    pub fn set_find_ranker(
        &mut self,
        rank: impl Fn(&str, &CancellationToken) -> Result<String> + Send + Sync + 'static,
    ) {
        self.rerank = Some(Box::new(rank));
    }
    pub(super) fn find_code(
        &self,
        call: &ExecuteCall<'_, '_, '_>,
        policy: Policy,
    ) -> Result<Value> {
        let q: Query = serde_json::from_str(call.arguments)?;
        let limit = q.limit.unwrap_or(10);
        ensure!(
            (1..=30).contains(&limit) && !q.query.trim().is_empty() && q.query.len() <= 1024,
            "Invalid find query or limit"
        );
        ensure!(
            q.keywords.len() <= 12
                && q.keywords
                    .iter()
                    .all(|k| !k.trim().is_empty() && k.len() <= 128),
            "Invalid keywords"
        );
        let words: BTreeSet<_> = if q.keywords.is_empty() {
            q.query
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .filter(|k| k.len() > 1)
                .take(12)
                .map(str::to_lowercase)
                .collect()
        } else {
            q.keywords.iter().map(|k| k.to_lowercase()).collect()
        };
        ensure!(!words.is_empty(), "Provide search keywords");
        let mut best = BTreeSet::new();
        let mut omitted = false;
        let mut lower_buf = String::new();
        let truncated = self.scan_candidates(
            call,
            policy,
            false,
            |_| true,
            |path, source| {
                let lower_path = path.to_lowercase();
                let path_score = words.iter().filter(|w| lower_path.contains(*w)).count();
                let mut lines = source.lines().enumerate().peekable();
                let mut prev = "";
                let mut last_end = 0;
                while let Some((i, line)) = lines.next() {
                    if i % 256 == 0 {
                        pp_core::cancellation::check(call.cancellation)?;
                    }
                    if i + 1 > last_end && line.len() <= 8192 {
                        lower_buf.clear();
                        if line.is_ascii() {
                            lower_buf.push_str(line);
                            lower_buf.make_ascii_lowercase();
                        } else {
                            lower_buf.extend(line.chars().flat_map(char::to_lowercase));
                        }
                        let hits = words.iter().filter(|w| lower_buf.contains(*w)).count();
                        if hits > 0 {
                            let exact = lower_buf
                                .split(|c: char| !c.is_alphanumeric() && c != '_')
                                .filter(|w| words.contains(*w))
                                .count()
                                .min(5);
                            let next = lines.peek().map(|(_, l)| *l);
                            let text = format!(
                                "{}\n{}\n{}",
                                clip(prev, 100),
                                clip(line, 300),
                                clip(next.unwrap_or(""), 100)
                            );
                            let context = text.to_lowercase();
                            let nearby = words.iter().filter(|w| context.contains(*w)).count();
                            last_end = i + 1 + usize::from(next.is_some());
                            best.insert((
                                std::cmp::Reverse(8 * hits + 3 * exact + 2 * nearby + path_score),
                                path.to_owned(),
                                i.max(1),
                                last_end,
                                text,
                            ));
                            if best.len() > 30 {
                                best.pop_last();
                                omitted = true;
                            }
                        }
                    }
                    prev = line;
                }
                Ok(true)
            },
        )?;
        let mut items: Vec<_> = best
            .into_iter()
            .enumerate()
            .map(|(id, (_, path, start, end, text))| {
                json!({
                    "id":id,"path":path,"start_line":start,"end_line":end,"text":text
                })
            })
            .collect();
        let mut method = "local";
        let mut reason = None;
        let mut reranked = 0;
        if self.find_settings.rerank && !items.is_empty() {
            if let Some(rank) = &self.rerank {
                let mut n = items.len().min(24);
                while n > 0
                    && json!({"query":q.query,"candidates":&items[..n]})
                        .to_string()
                        .len()
                        > 6000
                {
                    n -= 1;
                }
                if n == 0 {
                    reason = Some("budget")
                } else {
                    match ranking(rank, &q.query, &items[..n], call.cancellation) {
                        Ok(order) => {
                            let sorted: Vec<_> = order.iter().map(|i| items[*i].clone()).collect();
                            items[..n].clone_from_slice(&sorted);
                            method = "fast";
                            reranked = n;
                        }
                        Err(_) => reason = Some("fast_unavailable_or_invalid"),
                    }
                }
            } else {
                reason = Some("fast_unavailable")
            }
        }
        pp_core::cancellation::check(call.cancellation)?;
        let more = items.len() > limit;
        items.truncate(limit);
        Ok(json!({
            "ok":true,"results":items,"truncated":truncated||more||omitted,
            "ranking":method,"reranked":reranked,"fallback_reason":reason
        }))
    }
}
