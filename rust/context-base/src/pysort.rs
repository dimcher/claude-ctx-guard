use std::convert::Infallible;

/// The smallest run a merge starts from is never longer than this.
const MAX_MINRUN: usize = 64;
const MIN_GALLOP: usize = 7;

struct Run {
    base: usize,
    len: usize,
    power: u32,
}

/// The state of one CPython 3.13 `list.sort()` call.
///
/// Only `lt` decides the order, so with values that do not compare (NaN) the result is the one
/// CPython's timsort gives, step for step, not the one a different stable sort would give.
struct Sorter<'a, T> {
    lt: &'a dyn Fn(&T, &T) -> bool,
    min_gallop: usize,
    pending: Vec<Run>,
    listlen: usize,
}

/// Sorts `items` in place exactly as CPython 3.13 `list.sort()` does with `lt` as `<`.
pub fn sort<T: Clone>(items: &mut [T], lt: &dyn Fn(&T, &T) -> bool) {
    let total = items.len();
    if total < 2 {
        return;
    }
    let mut sorter = Sorter {
        lt,
        min_gallop: MIN_GALLOP,
        pending: Vec::new(),
        listlen: total,
    };
    sorter.find_and_merge_runs(items);
    sorter.force_collapse(items);
}

fn compute_minrun(mut n: usize) -> usize {
    let mut r = 0;
    while n >= MAX_MINRUN {
        r |= n & 1;
        n >>= 1;
    }
    n + r
}

fn powerloop(s1: usize, n1: usize, n2: usize, n: usize) -> u32 {
    let mut result = 0;
    let mut a = 2 * s1 + n1;
    let mut b = a + n1 + n2;
    loop {
        result += 1;
        if a >= n {
            a -= n;
            b -= n;
        } else if b >= n {
            break;
        }
        a <<= 1;
        b <<= 1;
    }
    result
}

fn reverse_last_equal<T>(run: &mut [T], n: usize, equal: &mut usize) {
    if *equal > 0 {
        let len = *equal + 1;
        run[n - len..n].reverse();
        *equal = 0;
    }
}

impl<T: Clone> Sorter<'_, T> {
    fn less(&self, a: &T, b: &T) -> bool {
        (self.lt)(a, b)
    }

    fn find_and_merge_runs(&mut self, items: &mut [T]) {
        let mut lo = 0;
        let mut remaining = items.len();
        let minrun = compute_minrun(remaining);
        while remaining > 0 {
            let mut n = self.count_run(&mut items[lo..lo + remaining]);
            if n < minrun {
                let force = remaining.min(minrun);
                self.binary_sort(&mut items[lo..lo + force], n);
                n = force;
            }
            self.found_new_run(items, n);
            self.pending.push(Run {
                base: lo,
                len: n,
                power: 0,
            });
            lo += n;
            remaining -= n;
        }
    }

    fn count_run(&self, run: &mut [T]) -> usize {
        let remaining = run.len();
        let mut n = 1;
        while n < remaining && !self.less(&run[n], &run[n - 1]) {
            n += 1;
        }
        if n == remaining {
            return n;
        }
        if n > 1 {
            if self.less(&run[0], &run[n - 1]) {
                return n;
            }
            run[..n].reverse();
        }
        n += 1;
        let mut equal = 0;
        while n < remaining {
            if self.less(&run[n], &run[n - 1]) {
                reverse_last_equal(run, n, &mut equal);
            } else if self.less(&run[n - 1], &run[n]) {
                break;
            } else {
                equal += 1;
            }
            n += 1;
        }
        reverse_last_equal(run, n, &mut equal);
        run[..n].reverse();
        while n < remaining && !self.less(&run[n], &run[n - 1]) {
            n += 1;
        }
        n
    }

    fn binary_sort(&self, run: &mut [T], sorted: usize) {
        for next in sorted.max(1)..run.len() {
            let mut left = 0;
            let mut right = next;
            while left < right {
                let middle = (left + right) >> 1;
                if self.less(&run[next], &run[middle]) {
                    right = middle;
                } else {
                    left = middle + 1;
                }
            }
            run[left..=next].rotate_right(1);
        }
    }

    fn gallop_left(&self, key: &T, a: &[T], hint: usize) -> usize {
        let n = a.len() as isize;
        let hint = hint as isize;
        let mut lastofs: isize = 0;
        let mut ofs: isize = 1;
        if self.less(&a[hint as usize], key) {
            let maxofs = n - hint;
            while ofs < maxofs && self.less(&a[(hint + ofs) as usize], key) {
                lastofs = ofs;
                ofs = (ofs << 1) + 1;
            }
            ofs = ofs.min(maxofs);
            lastofs += hint;
            ofs += hint;
        } else {
            let maxofs = hint + 1;
            while ofs < maxofs && !self.less(&a[(hint - ofs) as usize], key) {
                lastofs = ofs;
                ofs = (ofs << 1) + 1;
            }
            ofs = ofs.min(maxofs);
            let k = lastofs;
            lastofs = hint - ofs;
            ofs = hint - k;
        }
        lastofs += 1;
        while lastofs < ofs {
            let m = lastofs + ((ofs - lastofs) >> 1);
            if self.less(&a[m as usize], key) {
                lastofs = m + 1;
            } else {
                ofs = m;
            }
        }
        ofs as usize
    }

    fn gallop_right(&self, key: &T, a: &[T], hint: usize) -> usize {
        let n = a.len() as isize;
        let hint = hint as isize;
        let mut lastofs: isize = 0;
        let mut ofs: isize = 1;
        if self.less(key, &a[hint as usize]) {
            let maxofs = hint + 1;
            while ofs < maxofs && self.less(key, &a[(hint - ofs) as usize]) {
                lastofs = ofs;
                ofs = (ofs << 1) + 1;
            }
            ofs = ofs.min(maxofs);
            let k = lastofs;
            lastofs = hint - ofs;
            ofs = hint - k;
        } else {
            let maxofs = n - hint;
            while ofs < maxofs && !self.less(key, &a[(hint + ofs) as usize]) {
                lastofs = ofs;
                ofs = (ofs << 1) + 1;
            }
            ofs = ofs.min(maxofs);
            lastofs += hint;
            ofs += hint;
        }
        lastofs += 1;
        while lastofs < ofs {
            let m = lastofs + ((ofs - lastofs) >> 1);
            if self.less(key, &a[m as usize]) {
                ofs = m;
            } else {
                lastofs = m + 1;
            }
        }
        ofs as usize
    }

    fn found_new_run(&mut self, items: &mut [T], n2: usize) {
        let Some(last) = self.pending.last() else {
            return;
        };
        let power = powerloop(last.base, last.len, n2, self.listlen);
        while self.pending.len() > 1 && self.pending[self.pending.len() - 2].power > power {
            self.merge_at(items, self.pending.len() - 2);
        }
        if let Some(last) = self.pending.last_mut() {
            last.power = power;
        }
    }

    fn force_collapse(&mut self, items: &mut [T]) {
        while self.pending.len() > 1 {
            let mut n = self.pending.len() - 2;
            if n > 0 && self.pending[n - 1].len < self.pending[n + 1].len {
                n -= 1;
            }
            self.merge_at(items, n);
        }
    }

    fn merge_at(&mut self, items: &mut [T], i: usize) {
        let mut base_a = self.pending[i].base;
        let mut na = self.pending[i].len;
        let base_b = self.pending[i + 1].base;
        let mut nb = self.pending[i + 1].len;
        self.pending[i].len = na + nb;
        self.pending.remove(i + 1);
        let first_b = items[base_b].clone();
        let k = self.gallop_right(&first_b, &items[base_a..base_a + na], 0);
        base_a += k;
        na -= k;
        if na == 0 {
            return;
        }
        let last_a = items[base_a + na - 1].clone();
        nb = self.gallop_left(&last_a, &items[base_b..base_b + nb], nb - 1);
        if nb == 0 {
            return;
        }
        if na <= nb {
            self.merge_lo(items, base_a, na, base_b, nb);
        } else {
            self.merge_hi(items, base_a, na, base_b, nb);
        }
    }

    fn merge_lo(&mut self, items: &mut [T], base_a: usize, na: usize, pb: usize, nb: usize) {
        let mut merge = LowMerge::new(items, base_a, na, pb, nb);
        let finish = never_returns(self.run_low(items, &mut merge));
        merge.copy_tail(items, finish);
    }

    fn run_low(&mut self, items: &mut [T], merge: &mut LowMerge<T>) -> Flow<Infallible> {
        merge.take_b(items);
        merge.check_start()?;
        let mut min_gallop = self.min_gallop;
        loop {
            self.low_one_at_a_time(items, merge, min_gallop)?;
            min_gallop = self.low_gallop(items, merge, min_gallop + 1)? + 1;
            self.min_gallop = min_gallop;
        }
    }

    fn low_one_at_a_time(
        &self,
        items: &mut [T],
        merge: &mut LowMerge<T>,
        min_gallop: usize,
    ) -> Flow<()> {
        let (mut acount, mut bcount) = (0, 0);
        while acount < min_gallop && bcount < min_gallop {
            if self.less(&items[merge.pb], &merge.tmp[merge.ia]) {
                merge.take_b(items);
                (acount, bcount) = (0, bcount + 1);
                merge.check_b_left()?;
            } else {
                merge.take_a(items);
                (acount, bcount) = (acount + 1, 0);
                merge.check_a_left()?;
            }
        }
        Ok(())
    }

    fn low_gallop(
        &mut self,
        items: &mut [T],
        merge: &mut LowMerge<T>,
        mut min_gallop: usize,
    ) -> Flow<usize> {
        loop {
            min_gallop -= usize::from(min_gallop > 1);
            self.min_gallop = min_gallop;
            let acount = self.low_gallop_a(items, merge)?;
            merge.take_b(items);
            merge.check_b_left()?;
            let bcount = self.low_gallop_b(items, merge)?;
            merge.take_a(items);
            merge.check_a_left()?;
            if acount < MIN_GALLOP && bcount < MIN_GALLOP {
                return Ok(min_gallop);
            }
        }
    }

    fn low_gallop_a(&self, items: &mut [T], merge: &mut LowMerge<T>) -> Flow<usize> {
        let (ia, na) = (merge.ia, merge.na);
        let k = self.gallop_right(&items[merge.pb], &merge.tmp[ia..ia + na], 0);
        if k > 0 {
            merge.copy_a(items, k);
            merge.check_a_after_gallop()?;
        }
        Ok(k)
    }

    fn low_gallop_b(&self, items: &mut [T], merge: &mut LowMerge<T>) -> Flow<usize> {
        let (pb, nb) = (merge.pb, merge.nb);
        let k = self.gallop_left(&merge.tmp[merge.ia], &items[pb..pb + nb], 0);
        if k > 0 {
            merge.copy_b(items, k);
            merge.check_b_left()?;
        }
        Ok(k)
    }

    fn merge_hi(&mut self, items: &mut [T], base_a: usize, na: usize, base_b: usize, nb: usize) {
        let mut merge = HighMerge::new(items, base_a, na, base_b, nb);
        let finish = never_returns(self.run_high(items, &mut merge));
        merge.copy_tail(items, finish);
    }

    fn run_high(&mut self, items: &mut [T], merge: &mut HighMerge<T>) -> Flow<Infallible> {
        merge.take_a(items);
        merge.check_start()?;
        let mut min_gallop = self.min_gallop;
        loop {
            self.high_one_at_a_time(items, merge, min_gallop)?;
            min_gallop = self.high_gallop(items, merge, min_gallop + 1)? + 1;
            self.min_gallop = min_gallop;
        }
    }

    fn high_one_at_a_time(
        &self,
        items: &mut [T],
        merge: &mut HighMerge<T>,
        min_gallop: usize,
    ) -> Flow<()> {
        let (mut acount, mut bcount) = (0, 0);
        while acount < min_gallop && bcount < min_gallop {
            if self.less(&merge.tmp[at(merge.ib)], &items[at(merge.ia)]) {
                merge.take_a(items);
                (acount, bcount) = (acount + 1, 0);
                merge.check_a_left()?;
            } else {
                merge.take_b(items);
                (acount, bcount) = (0, bcount + 1);
                merge.check_b_left()?;
            }
        }
        Ok(())
    }

    fn high_gallop(
        &mut self,
        items: &mut [T],
        merge: &mut HighMerge<T>,
        mut min_gallop: usize,
    ) -> Flow<usize> {
        loop {
            min_gallop -= usize::from(min_gallop > 1);
            self.min_gallop = min_gallop;
            let acount = self.high_gallop_a(items, merge)?;
            merge.take_b(items);
            merge.check_b_left()?;
            let bcount = self.high_gallop_b(items, merge)?;
            merge.take_a(items);
            merge.check_a_left()?;
            if acount < MIN_GALLOP && bcount < MIN_GALLOP {
                return Ok(min_gallop);
            }
        }
    }

    fn high_gallop_a(&self, items: &mut [T], merge: &mut HighMerge<T>) -> Flow<usize> {
        let (base_a, na) = (merge.base_a, merge.na);
        let key = &merge.tmp[at(merge.ib)];
        let k = na - self.gallop_right(key, &items[base_a..base_a + na], na - 1);
        if k > 0 {
            merge.copy_a(items, k);
            merge.check_a_left()?;
        }
        Ok(k)
    }

    fn high_gallop_b(&self, items: &mut [T], merge: &mut HighMerge<T>) -> Flow<usize> {
        let nb = merge.nb;
        let k = nb - self.gallop_left(&items[at(merge.ia)], &merge.tmp[..nb], nb - 1);
        if k > 0 {
            merge.copy_b(items, k);
            merge.check_b_after_gallop()?;
        }
        Ok(k)
    }
}

/// How a merge ends: `Rest` copies what is left of the run CPython keeps for last (B in
/// `merge_lo`, A in `merge_hi`) and then the one item held back; `Done` copies what is left of
/// the saved run.
#[derive(Clone, Copy)]
enum Finish {
    Rest,
    Done,
}

/// A merge step either goes on or stops with how the merge ends.
type Flow<T> = Result<T, Finish>;

fn never_returns(flow: Flow<Infallible>) -> Finish {
    match flow {
        Ok(never) => match never {},
        Err(finish) => finish,
    }
}

fn stop_if(condition: bool, finish: Finish) -> Flow<()> {
    if condition {
        Err(finish)
    } else {
        Ok(())
    }
}

fn at(index: isize) -> usize {
    index as usize
}

/// `merge_lo`: run A is saved in `tmp` and the merge fills the slice from the left.
struct LowMerge<T> {
    tmp: Vec<T>,
    ia: usize,
    na: usize,
    pb: usize,
    nb: usize,
    dest: usize,
}

impl<T: Clone> LowMerge<T> {
    fn new(items: &[T], base_a: usize, na: usize, pb: usize, nb: usize) -> Self {
        LowMerge {
            tmp: items[base_a..base_a + na].to_vec(),
            ia: 0,
            na,
            pb,
            nb,
            dest: base_a,
        }
    }

    fn take_a(&mut self, items: &mut [T]) {
        items[self.dest] = self.tmp[self.ia].clone();
        self.dest += 1;
        self.ia += 1;
        self.na -= 1;
    }

    fn take_b(&mut self, items: &mut [T]) {
        items[self.dest] = items[self.pb].clone();
        self.dest += 1;
        self.pb += 1;
        self.nb -= 1;
    }

    fn copy_a(&mut self, items: &mut [T], k: usize) {
        items[self.dest..self.dest + k].clone_from_slice(&self.tmp[self.ia..self.ia + k]);
        self.dest += k;
        self.ia += k;
        self.na -= k;
    }

    fn copy_b(&mut self, items: &mut [T], k: usize) {
        for j in 0..k {
            items[self.dest + j] = items[self.pb + j].clone();
        }
        self.dest += k;
        self.pb += k;
        self.nb -= k;
    }

    fn check_start(&self) -> Flow<()> {
        self.check_b_left()?;
        stop_if(self.na == 1, Finish::Rest)
    }

    fn check_a_left(&self) -> Flow<()> {
        stop_if(self.na == 1, Finish::Rest)
    }

    fn check_a_after_gallop(&self) -> Flow<()> {
        self.check_a_left()?;
        stop_if(self.na == 0, Finish::Done)
    }

    fn check_b_left(&self) -> Flow<()> {
        stop_if(self.nb == 0, Finish::Done)
    }

    fn copy_tail(&mut self, items: &mut [T], finish: Finish) {
        match finish {
            Finish::Rest => {
                let nb = self.nb;
                self.copy_b(items, nb);
                items[self.dest] = self.tmp[self.ia].clone();
            }
            Finish::Done => {
                let (dest, ia, na) = (self.dest, self.ia, self.na);
                items[dest..dest + na].clone_from_slice(&self.tmp[ia..ia + na]);
            }
        }
    }
}

/// `merge_hi`: run B is saved in `tmp` and the merge fills the slice from the right.
struct HighMerge<T> {
    tmp: Vec<T>,
    base_a: usize,
    ia: isize,
    na: usize,
    ib: isize,
    nb: usize,
    dest: isize,
}

impl<T: Clone> HighMerge<T> {
    fn new(items: &[T], base_a: usize, na: usize, base_b: usize, nb: usize) -> Self {
        HighMerge {
            tmp: items[base_b..base_b + nb].to_vec(),
            base_a,
            ia: (base_a + na - 1) as isize,
            na,
            ib: nb as isize - 1,
            nb,
            dest: (base_b + nb - 1) as isize,
        }
    }

    fn take_a(&mut self, items: &mut [T]) {
        items[at(self.dest)] = items[at(self.ia)].clone();
        self.dest -= 1;
        self.ia -= 1;
        self.na -= 1;
    }

    fn take_b(&mut self, items: &mut [T]) {
        items[at(self.dest)] = self.tmp[at(self.ib)].clone();
        self.dest -= 1;
        self.ib -= 1;
        self.nb -= 1;
    }

    fn copy_a(&mut self, items: &mut [T], k: usize) {
        self.dest -= k as isize;
        self.ia -= k as isize;
        for j in (1..=k as isize).rev() {
            items[at(self.dest + j)] = items[at(self.ia + j)].clone();
        }
        self.na -= k;
    }

    fn copy_b(&mut self, items: &mut [T], k: usize) {
        self.dest -= k as isize;
        self.ib -= k as isize;
        for j in 1..=k as isize {
            items[at(self.dest + j)] = self.tmp[at(self.ib + j)].clone();
        }
        self.nb -= k;
    }

    fn check_start(&self) -> Flow<()> {
        self.check_a_left()?;
        self.check_b_left()
    }

    fn check_a_left(&self) -> Flow<()> {
        stop_if(self.na == 0, Finish::Done)
    }

    fn check_b_left(&self) -> Flow<()> {
        stop_if(self.nb == 1, Finish::Rest)
    }

    fn check_b_after_gallop(&self) -> Flow<()> {
        self.check_b_left()?;
        stop_if(self.nb == 0, Finish::Done)
    }

    fn copy_tail(&mut self, items: &mut [T], finish: Finish) {
        match finish {
            Finish::Rest => {
                let na = self.na as isize;
                let start = self.dest + 1 - na;
                let from = self.ia + 1 - na;
                for j in (0..na).rev() {
                    items[at(start + j)] = items[at(from + j)].clone();
                }
                self.dest -= na;
                items[at(self.dest)] = self.tmp[at(self.ib)].clone();
            }
            Finish::Done if self.nb > 0 => {
                let start = at(self.dest - (self.nb as isize - 1));
                items[start..start + self.nb].clone_from_slice(&self.tmp[..self.nb]);
            }
            Finish::Done => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::sort;

    fn sorted_with_nan(values: &[f64]) -> Vec<String> {
        let mut items = values.to_vec();
        sort(&mut items, &|a: &f64, b: &f64| a < b);
        items.iter().map(|v| format!("{v}")).collect()
    }

    #[test]
    fn sorts_plain_numbers_and_keeps_equal_ones_in_order() {
        let mut items: Vec<(i32, usize)> = (0..300).map(|i| ((i * 37) % 11, i as usize)).collect();
        let mut expected = items.clone();
        expected.sort_by_key(|item| item.0);
        sort(&mut items, &|a: &(i32, usize), b: &(i32, usize)| a.0 < b.0);
        assert_eq!(items, expected);
    }

    #[test]
    fn nan_lands_where_cpython_puts_it() {
        let nan = f64::NAN;
        assert_eq!(
            sorted_with_nan(&[3.0, nan, 1.0, 2.0]),
            ["3", "NaN", "1", "2"]
        );
        assert_eq!(
            sorted_with_nan(&[3.0, 2.0, nan, 1.0]),
            ["2", "NaN", "1", "3"]
        );
        assert_eq!(
            sorted_with_nan(&[nan, 5.0, 4.0, 3.0, nan, 1.0]),
            ["3", "NaN", "1", "4", "NaN", "5"]
        );
    }

    #[test]
    fn long_runs_with_nan_merge_like_cpython() {
        let values: Vec<f64> = (0..200)
            .map(|i| {
                if i % 17 == 5 {
                    f64::NAN
                } else {
                    ((i * 7919) % 101) as f64
                }
            })
            .collect();
        let got = sorted_with_nan(&values);
        assert_eq!(got.join(","), include_str!("pysort_expected.txt").trim());
    }
}
