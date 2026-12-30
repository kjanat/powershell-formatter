use super::*;
use crate::members::catalog::Operation as Op;

impl Call<'_> {
    fn search(
        &self,
        items: impl DoubleEndedIterator<Item = bool> + ExactSizeIterator,
        indices: &[Value],
    ) -> Result<Option<usize>, Error> {
        let len = items.len();
        let backward = self.method == Op::LastIndexOf;
        if backward && len == 0 {
            return Ok(None);
        }
        let start = match indices.first() {
            Some(v) => self.int(v, "startIndex")?,
            None if backward => (len - 1) as i32,
            None => 0,
        };
        let count = indices.get(1).map(|v| self.int(v, "count")).transpose()?;
        let i = start as usize;
        if backward {
            if start < 0 {
                return Err(self.bad_value("startIndex", start, "a non-negative value"));
            }
            if i >= len {
                return Err(self.bounds(
                    "startIndex",
                    if count.is_some() {
                        "Larger than collection size."
                    } else {
                        INDEX
                    },
                ));
            }
            if let Some(n) = count
                && n < 0
            {
                return Err(self.bad_value("count", n, "a non-negative value"));
            }
            let n = count.map_or(i + 1, |n| n as usize);
            if n > i + 1 {
                return Err(self.bounds("count", "Larger than collection size."));
            }
            let lo = i + 1 - n;
            Ok(items
                .skip(lo)
                .take(n)
                .rposition(std::convert::identity)
                .map(|j| lo + j))
        } else {
            if i > len {
                return Err(self.bounds("startIndex", INSERT));
            }
            let n = count.map_or(len - i, |n| n as usize);
            if n > len - i {
                return Err(self.bounds("count","Count must be positive and count must refer to a location within the string/array/collection."));
            }
            Ok(items
                .skip(i)
                .take(n)
                .position(std::convert::identity)
                .map(|j| i + j))
        }
    }

    fn sorted(&self, frame: &Frame<'_>, items: &mut [Value]) -> Result<Output, Error> {
        let (range, rest) = match (self.method, self.args) {
            (Op::Sort, [i, n, c]) => (self.range(i, n, items.len())?, std::slice::from_ref(c)),
            (Op::BinarySearch, [i, n, rest @ ..]) if rest.len() == 2 => {
                (self.range(i, n, items.len())?, rest)
            }
            _ => (0..items.len(), self.args),
        };
        let (query, comparer) = if self.method == Op::Sort {
            (None, rest.first())
        } else {
            (rest.first(), rest.get(1))
        };
        let cmp = comparer
            .map(|v| self.comparer(frame, v))
            .transpose()?
            .flatten();
        let failed = || {
            self.fail(
                "InvalidOperationException",
                "Failed to compare two elements in the array.",
            )
        };
        if let Some(query) = query {
            // The CLR returns the complement of the insertion position.
            let (mut lo, mut hi) = (range.start, range.end);
            while lo < hi {
                let mid = lo + (hi - lo - 1) / 2;
                match compare(&items[mid], query, cmp).ok_or_else(failed)?.cmp(&0) {
                    std::cmp::Ordering::Less => lo = mid + 1,
                    std::cmp::Ordering::Greater => hi = mid,
                    std::cmp::Ordering::Equal => return Ok(Some(size(mid, self.span)?)),
                }
            }
            return Ok(Some(Value::Int32(!(lo as i32))));
        }
        // Validate that non-null values share a comparable CLR type before
        // sorting, so a failed comparer cannot create an inconsistent order.
        let slice = &mut items[range];
        let mut values = slice.iter().filter(|v| **v != Value::Null);
        if let Some(first) = values.next()
            && values.any(|v| compare(first, v, cmp).is_none())
        {
            return Err(failed());
        }
        slice.sort_unstable_by(|a, b| compare(a, b, cmp).unwrap_or_default().cmp(&0));
        Ok(None)
    }

    // A range can be smaller than its backing list. Growth affects the
    // entire list, and Clone copies even the elements outside the range.
    fn check_backing_size(&self, frame: &Frame<'_>, additional: usize) -> Result<(), Error> {
        if frame.execution_limits().collection_items.is_none() && additional == 0 {
            return Ok(());
        }
        let root = frame.list_root(self.h).map_err(|e| self.runtime(e))?;
        let total = frame.list_count(root).map_err(|e| self.runtime(e))?;
        crate::limits::collection(frame, total.saturating_add(additional), self.span)
    }

    pub(super) fn list(&self, frame: &mut Frame<'_>) -> Result<Output, Error> {
        let h = self.h;
        let runtime = |e| self.runtime(e);
        let len = frame.list_window_count(h).map_err(runtime)?;
        let range = matches!(frame.inspect(h),Ok(Object::List(l)) if l.is_range());
        // A range rejects trimming unconditionally. GetRange checks its
        // explicit offsets before checking for concurrent modification.
        if self.method == Op::TrimToSize && range {
            return Err(self.fail(
                "NotSupportedException",
                "The specified operation is not supported on Ranges.",
            ));
        }
        if let (Op::GetRange, [i, count]) = (self.method, self.args) {
            let r = self.range(i, count, len)?;
            return frame
                .list_range(h, r.start, r.len())
                .map(|x| Some(Value::Object(x)))
                .map_err(runtime);
        }
        if range {
            frame.list_version(h).map_err(runtime)?;
        }
        match (self.method, self.args) {
            (Op::ReadCapacity, []) => {
                return size(frame.list_capacity(h).map_err(runtime)?, self.span).map(Some);
            }
            (Op::WriteCapacity, [value]) => {
                let n = self.int(value, "value")?;
                if n < 0 || (n as usize) < len {
                    return Err(self.bounds("value", "capacity was less than the current size."));
                }
                frame.set_list_capacity(h, n as usize).map_err(runtime)?;
                return Ok(None);
            }
            (Op::TrimToSize, []) => {
                frame.set_list_capacity(h, len).map_err(runtime)?;
                return Ok(None);
            }
            (Op::Clone, []) => {
                self.check_backing_size(frame, 0)?;
                return frame
                    .clone_list(h)
                    .map(|h| Some(Value::Object(h)))
                    .map_err(runtime);
            }
            _ => {}
        }
        let mut output = None;
        let (start, removed, replacement) = match (self.method, self.args) {
            (Op::ReadItem | Op::Item, [i]) => {
                return frame
                    .list_item(h, self.position(i, len, false)?)
                    .map(Some)
                    .map_err(runtime);
            }
            (Op::WriteItem, [i, v]) => (self.position(i, len, false)?, 1, vec![v.clone()]),
            (Op::Add, [v]) => {
                output = Some(size(len, self.span)?);
                (len, 0, vec![v.clone()])
            }
            (Op::Insert, [i, v]) => (self.position(i, len, true)?, 0, vec![v.clone()]),
            (Op::RemoveAt, [i]) => (self.position(i, len, false)?, 1, vec![]),
            (Op::Clear, []) => (0, len, vec![]),
            (Op::Contains | Op::IndexOf | Op::LastIndexOf | Op::Remove, [v, indices @ ..]) => {
                let matches = frame.list_matches(h, v).map_err(runtime)?;
                let i = self.search(matches, indices)?;
                if self.method != Op::Remove {
                    return Ok(Some(found_value(self.method, i)));
                }
                let Some(i) = i else { return Ok(None) };
                (i, 1, vec![])
            }
            (Op::RemoveRange, [i, n]) => {
                let r = self.range(i, n, len)?;
                if r.is_empty() {
                    return Ok(None);
                }
                (r.start, r.len(), vec![])
            }
            (Op::AddRange | Op::InsertRange | Op::SetRange, args) => {
                let (index, collection) = match args {
                    [v] => (len, v),
                    [i, v] => (self.position(i, len, true)?, v),
                    _ => return Err(Error::Unsupported(self.span)),
                };
                let more = match collection {
                    Value::Null => return Err(self.null("c")),
                    Value::Object(h) => self.values(frame, *h)?,
                    _ => return Err(self.invalid_interface(frame, collection, "c", "ICollection")),
                };
                if more.is_empty() {
                    return Ok(None);
                }
                if self.method == Op::SetRange {
                    if more.len() > len - index {
                        return Err(self.bounds("index", INSERT));
                    }
                    (index, more.len(), more)
                } else {
                    (index, 0, more)
                }
            }
            _ => {
                let mut items = frame.list_boxes(h).map_err(runtime)?;
                match (self.method, self.args) {
                    (Op::ToArray, _) => return self.to_array(frame, items),
                    (Op::Reverse, []) => items.reverse(),
                    (Op::Reverse, [i, n]) => items[self.range(i, n, len)?].reverse(),
                    (Op::BinarySearch, _) => return self.sorted(frame, &mut items),
                    (Op::Sort, _) => {
                        self.sorted(frame, &mut items)?;
                    }
                    _ => return Err(Error::Unsupported(self.span)),
                }
                (0, len, items)
            }
        };
        if replacement.len() > removed {
            self.check_backing_size(frame, replacement.len() - removed)?;
        }
        frame
            .splice_list(h, start, removed, replacement)
            .map_err(runtime)?;
        Ok(output)
    }
}
