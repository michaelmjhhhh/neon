#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Height {
    Top,
    Middle,
    Bottom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Edge {
    pub(crate) from: (usize, Height),
    pub(crate) to: (usize, Height),
    pub(crate) color: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GraphRow {
    pub(crate) lane: usize,
    pub(crate) color: usize,
    pub(crate) edges: Vec<Edge>,
}

impl GraphRow {
    pub(crate) fn width(&self) -> usize {
        self.edges
            .iter()
            .flat_map(|edge| [edge.from.0, edge.to.0])
            .chain([self.lane])
            .max()
            .map_or(1, |lane| lane + 1)
    }
}

#[derive(Clone, Copy)]
struct Lane<'a> {
    expected_commit: &'a str,
    color: usize,
}

pub(crate) fn layout<'a>(
    commits: impl IntoIterator<Item = (&'a str, &'a [String])>,
) -> Vec<GraphRow> {
    let mut lanes: Vec<Option<Lane<'a>>> = Vec::new();
    let mut next_color = 0;
    let mut new_color = || {
        let color = next_color;
        next_color += 1;
        color
    };
    let mut rows = Vec::new();

    for (id, parents) in commits {
        let waiting: Vec<usize> = lanes
            .iter()
            .enumerate()
            .filter(|(_, lane)| lane.is_some_and(|lane| lane.expected_commit == id))
            .map(|(ix, _)| ix)
            .collect();
        let (lane, color) = match waiting.first() {
            Some(&ix) => (ix, lanes[ix].map_or(0, |lane| lane.color)),
            None => (free_lane(&mut lanes), new_color()),
        };

        let mut edges = Vec::new();
        for (ix, slot) in lanes.iter().enumerate() {
            if let Some(slot) = *slot {
                if slot.expected_commit == id {
                    edges.push(Edge {
                        from: (ix, Height::Top),
                        to: (lane, Height::Middle),
                        color: slot.color,
                    });
                } else {
                    edges.push(Edge {
                        from: (ix, Height::Top),
                        to: (ix, Height::Bottom),
                        color: slot.color,
                    });
                }
            }
        }
        for ix in waiting {
            lanes[ix] = None;
        }

        for (nth, parent) in parents.iter().enumerate() {
            let parent = parent.as_str();
            if nth == 0 {
                lanes[lane] = Some(Lane {
                    expected_commit: parent,
                    color,
                });
                edges.push(Edge {
                    from: (lane, Height::Middle),
                    to: (lane, Height::Bottom),
                    color,
                });
                continue;
            }
            let existing = lanes
                .iter()
                .position(|slot| slot.is_some_and(|lane| lane.expected_commit == parent));
            let (target, edge_color) = match existing {
                Some(ix) => (ix, lanes[ix].map_or(0, |lane| lane.color)),
                None => {
                    let ix = free_lane(&mut lanes);
                    let color = new_color();
                    lanes[ix] = Some(Lane {
                        expected_commit: parent,
                        color,
                    });
                    (ix, color)
                }
            };
            edges.push(Edge {
                from: (lane, Height::Middle),
                to: (target, Height::Bottom),
                color: edge_color,
            });
        }

        while lanes.last().is_some_and(Option::is_none) {
            lanes.pop();
        }
        rows.push(GraphRow { lane, color, edges });
    }
    rows
}

fn free_lane(lanes: &mut Vec<Option<Lane<'_>>>) -> usize {
    match lanes.iter().position(Option::is_none) {
        Some(ix) => ix,
        None => {
            lanes.push(None);
            lanes.len() - 1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(commits: &[(&str, &[&str])]) -> Vec<GraphRow> {
        let owned: Vec<(String, Vec<String>)> = commits
            .iter()
            .map(|(id, parents)| {
                (
                    id.to_string(),
                    parents.iter().map(|parent| parent.to_string()).collect(),
                )
            })
            .collect();
        layout(
            owned
                .iter()
                .map(|(id, parents)| (id.as_str(), parents.as_slice())),
        )
    }

    #[test]
    fn keeps_a_straight_history_in_one_lane() {
        let rows = rows(&[("c", &["b"]), ("b", &["a"]), ("a", &[])]);
        assert!(rows.iter().all(|row| row.lane == 0 && row.width() == 1));
        assert!(rows.iter().all(|row| row.color == 0));
        assert_eq!(
            rows[2].edges,
            [Edge {
                from: (0, Height::Top),
                to: (0, Height::Middle),
                color: 0
            }]
        );
    }

    #[test]
    fn opens_a_lane_for_a_merged_branch_and_closes_it_at_the_fork() {
        let rows = rows(&[("m", &["b", "s"]), ("s", &["a"]), ("b", &["a"]), ("a", &[])]);
        assert_eq!(rows[0].lane, 0);
        assert_eq!(rows[0].width(), 2);
        assert_eq!(rows[1].lane, 1);
        assert_ne!(rows[1].color, rows[0].color);
        assert!(rows[1].edges.contains(&Edge {
            from: (0, Height::Top),
            to: (0, Height::Bottom),
            color: 0
        }));
        assert_eq!(rows[2].lane, 0);
        assert_eq!(rows[3].lane, 0);
        let incoming: Vec<_> = rows[3]
            .edges
            .iter()
            .filter(|edge| edge.to == (0, Height::Middle))
            .map(|edge| edge.from.0)
            .collect();
        assert_eq!(incoming, [0, 1]);
    }

    #[test]
    fn runs_a_lane_past_the_end_of_a_short_history() {
        let rows = rows(&[("b", &["a"])]);
        assert_eq!(
            rows[0].edges,
            [Edge {
                from: (0, Height::Middle),
                to: (0, Height::Bottom),
                color: 0
            }]
        );
    }

    #[test]
    fn places_unrelated_branch_tips_side_by_side() {
        let rows = rows(&[("x", &["a"]), ("y", &["b"]), ("a", &[]), ("b", &[])]);
        assert_eq!((rows[0].lane, rows[1].lane), (0, 1));
        assert_eq!((rows[2].lane, rows[3].lane), (0, 1));
    }
}
