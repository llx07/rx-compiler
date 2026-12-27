use std::ops::Range;

use crate::ir::{BlockId, FunctionBody};

pub(super) struct DomInfo {
    preds: Vec<Vec<BlockId>>,
    intervals: Vec<Range<usize>>,
    dom_children: Vec<Vec<BlockId>>,
    df: Vec<Vec<BlockId>>,
}

impl DomInfo {
    /// 前置条件：所有基本块均从入口 BlockId(0) 可达。
    pub(super) fn new(body: &FunctionBody) -> Self {
        if body.blocks.is_empty() {
            return Self {
                preds: Vec::new(),
                intervals: Vec::new(),
                dom_children: Vec::new(),
                df: Vec::new(),
            };
        }

        let mut preds = body.predecessors();
        for block_preds in &mut preds {
            block_preds.dedup();
        }
        let (rpo, rpo_num) = compute_rpo(body);
        let idom = compute_idom(&preds, &rpo, &rpo_num);
        let dom_children = build_dom_children(&idom);
        let df = compute_df(&preds, &idom);

        Self {
            preds,
            intervals: compute_intervals(&dom_children),
            dom_children,
            df,
        }
    }

    pub(super) fn preds(&self, block: BlockId) -> &[BlockId] {
        &self.preds[usize::from(block)]
    }

    pub(super) fn preorder(&self, block: BlockId) -> usize {
        self.intervals[usize::from(block)].start
    }

    pub(super) fn dominates(&self, dominator: BlockId, block: BlockId) -> bool {
        self.intervals[usize::from(dominator)].contains(&self.preorder(block))
    }

    pub(super) fn dom_children(&self, block: BlockId) -> &[BlockId] {
        &self.dom_children[usize::from(block)]
    }

    pub(super) fn df(&self, block: BlockId) -> &[BlockId] {
        &self.df[usize::from(block)]
    }
}

/// 支配树中每棵子树的先序编号构成一个左闭右开区间。
fn compute_intervals(children: &[Vec<BlockId>]) -> Vec<Range<usize>> {
    fn dfs(
        block: BlockId,
        children: &[Vec<BlockId>],
        intervals: &mut [Range<usize>],
        start: usize,
    ) -> usize {
        let index = usize::from(block);
        let mut end = start + 1;
        for &child in &children[index] {
            end = dfs(child, children, intervals, end);
        }
        intervals[index] = start..end;
        end
    }

    let mut intervals = vec![0..0; children.len()];
    dfs(BlockId(0), children, &mut intervals, 0);
    intervals
}

fn compute_rpo(body: &FunctionBody) -> (Vec<BlockId>, Vec<usize>) {
    fn dfs(
        body: &FunctionBody,
        block: BlockId,
        visited: &mut [bool],
        postorder: &mut Vec<BlockId>,
    ) {
        let index = usize::from(block);
        if visited[index] {
            return;
        }
        visited[index] = true;
        let terminator = body.blocks[index]
            .terminator
            .as_ref()
            .expect("block must have a terminator");
        for succ in terminator.successors() {
            dfs(body, succ, visited, postorder);
        }
        postorder.push(block);
    }

    let mut visited = vec![false; body.blocks.len()];
    let mut rpo = Vec::with_capacity(body.blocks.len());
    dfs(body, BlockId(0), &mut visited, &mut rpo);
    debug_assert_eq!(
        rpo.len(),
        body.blocks.len(),
        "all blocks must be reachable from entry"
    );
    rpo.reverse();

    let mut rpo_num = vec![0; body.blocks.len()];
    for (order, &block) in rpo.iter().enumerate() {
        rpo_num[usize::from(block)] = order;
    }
    (rpo, rpo_num)
}

fn compute_idom(preds: &[Vec<BlockId>], rpo: &[BlockId], rpo_num: &[usize]) -> Vec<BlockId> {
    let mut idom = vec![None; preds.len()];
    idom[0] = Some(BlockId(0));

    let mut changed = true;
    while changed {
        changed = false;
        for &block in &rpo[1..] {
            let mut new_idom = None;
            for &pred in &preds[usize::from(block)] {
                if idom[usize::from(pred)].is_some() {
                    new_idom = Some(match new_idom {
                        Some(current) => intersect(pred, current, &idom, rpo_num),
                        None => pred,
                    });
                }
            }
            let index = usize::from(block);
            if idom[index] != new_idom {
                idom[index] = new_idom;
                changed = true;
            }
        }
    }

    idom.into_iter()
        .map(|parent| parent.expect("reachable block must have an immediate dominator"))
        .collect()
}

fn intersect(
    mut a: BlockId,
    mut b: BlockId,
    idom: &[Option<BlockId>],
    rpo_num: &[usize],
) -> BlockId {
    while a != b {
        while rpo_num[usize::from(a)] > rpo_num[usize::from(b)] {
            a = idom[usize::from(a)].expect("dominator chain must be initialized");
        }
        while rpo_num[usize::from(b)] > rpo_num[usize::from(a)] {
            b = idom[usize::from(b)].expect("dominator chain must be initialized");
        }
    }
    a
}

fn build_dom_children(idom: &[BlockId]) -> Vec<Vec<BlockId>> {
    let mut dom_children = vec![Vec::new(); idom.len()];
    for (index, &parent) in idom.iter().enumerate().skip(1) {
        dom_children[usize::from(parent)].push(BlockId(index as u32));
    }
    dom_children
}

fn compute_df(preds: &[Vec<BlockId>], idom: &[BlockId]) -> Vec<Vec<BlockId>> {
    let mut df = vec![Vec::new(); preds.len()];
    for (index, block_preds) in preds.iter().enumerate() {
        if block_preds.len() < 2 {
            continue;
        }
        let block = BlockId(index as u32);
        let stop = idom[index];
        for &pred in block_preds {
            let mut runner = pred;
            while runner != stop {
                let runner_df = &mut df[usize::from(runner)];
                if runner_df.last() != Some(&block) {
                    runner_df.push(block);
                }
                runner = idom[usize::from(runner)];
            }
        }
    }
    df
}
