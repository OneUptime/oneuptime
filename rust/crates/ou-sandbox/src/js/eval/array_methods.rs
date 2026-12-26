//! `Array.prototype` methods, merge sort, and JSON preparation/revival helpers.

use super::*;

#[derive(Clone, Copy)]
pub(super) struct JsonPrepareOptions<'a> {
    pub(super) replacer: Option<&'a JsValue>,
    pub(super) whitelist: Option<&'a json::Whitelist<'a>>,
}

impl Evaluator {
    pub(super) async fn call_array_method(
        &self,
        cell: &SharedCell<JsArrayData>,
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        match method {
            "push" | "pop" | "shift" | "unshift" | "reverse" | "toReversed" | "splice" | "fill"
            | "sort" | "toSorted" | "with" | "toSpliced" | "copyWithin" => {
                self.call_array_mutator_method(cell, method, args, depth, callee)
                    .await
            }
            "at" | "toString" | "toLocaleString" | "join" | "includes" | "indexOf"
            | "lastIndexOf" | "slice" | "concat" | "flat" | "entries" | "keys" | "values" => {
                self.call_array_search_method(cell, method, args, callee)
                    .await
            }
            "flatMap" | "map" | "filter" | "reduce" | "reduceRight" | "find" | "findIndex"
            | "findLast" | "findLastIndex" | "some" | "every" | "forEach" => {
                self.call_array_callback_method(cell, method, args, depth, callee)
                    .await
            }
            _ => Err(callee.not_a_function()),
        }
    }

    pub(super) async fn call_array_mutator_method(
        &self,
        cell: &SharedCell<JsArrayData>,
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        let arr_val = JsValue::Array(cell.clone());
        match method {
            "push" => {
                for value in &args {
                    check_nesting_at(value, 1)?;
                }
                let len = cell.push_all(args);
                self.host.memory.check()?;
                Ok(JsValue::Number(len as f64))
            }
            "pop" => Ok(cell.edit(|d| d.items.pop()).unwrap_or(JsValue::Undefined)),
            "shift" => Ok(cell.edit(|d| {
                if d.items.is_empty() {
                    JsValue::Undefined
                } else {
                    d.items.remove(0)
                }
            })),
            "unshift" => {
                for value in &args {
                    check_nesting_at(value, 1)?;
                }
                let has_cont = args
                    .iter()
                    .any(|v| matches!(v, JsValue::Array(_) | JsValue::Object(_)));
                let len = cell.edit(|d| {
                    d.items.splice(0..0, args);
                    d.items.len()
                });
                if has_cont {
                    bump_nesting_epoch();
                }
                self.host.memory.check()?;
                Ok(JsValue::Number(len as f64))
            }
            "reverse" => {
                cell.edit(|d| d.items.reverse());
                Ok(arr_val)
            }
            "toReversed" => {
                let mut copy = cell.snapshot();
                copy.reverse();
                Ok(JsValue::array(copy))
            }
            "splice" => {
                let len = cell.len();
                let start = match args.first() {
                    None | Some(JsValue::Undefined) => return Ok(JsValue::array(Vec::new())),
                    Some(v) => {
                        let i = v.to_number() as isize;
                        if i < 0 {
                            (len as isize + i).max(0) as usize
                        } else {
                            (i as usize).min(len)
                        }
                    }
                };
                let delete_count = match args.get(1) {
                    None | Some(JsValue::Undefined) => len.saturating_sub(start),
                    Some(v) => (v.to_number().max(0.0) as usize).min(len.saturating_sub(start)),
                };
                let insert_items: Vec<JsValue> = args.into_iter().skip(2).collect();
                for v in &insert_items {
                    check_nesting_at(v, 1)?;
                }
                let has_cont = insert_items
                    .iter()
                    .any(|v| matches!(v, JsValue::Array(_) | JsValue::Object(_)));
                let removed: Vec<JsValue> = cell.edit(|d| {
                    let end = (start + delete_count).min(d.items.len());
                    d.items.splice(start..end, insert_items).collect()
                });
                if has_cont {
                    bump_nesting_epoch();
                }
                self.host.memory.check()?;
                Ok(JsValue::array(removed))
            }
            "fill" => {
                let fill_val = args.first().cloned().unwrap_or(JsValue::Undefined);
                check_nesting_at(&fill_val, 1)?;
                let len = cell.len();
                let slice_args: Vec<JsValue> = args.into_iter().skip(1).collect();
                let (start, end) = slice_bounds(len, &slice_args, true);
                let has_cont = matches!(fill_val, JsValue::Array(_) | JsValue::Object(_));
                cell.edit(|d| {
                    let end = end.min(d.items.len());
                    for slot in d.items.get_mut(start..end).into_iter().flatten() {
                        *slot = fill_val.clone();
                    }
                });
                if has_cont {
                    bump_nesting_epoch();
                }
                Ok(arr_val)
            }
            "sort" | "toSorted" => {
                let compare_fn = args.first().filter(|v| !matches!(v, JsValue::Undefined));
                if let Some(cb) = compare_fn {
                    callback(Some(cb))?;
                }
                let snapshot = cell.snapshot();
                let sorted = self.sort_items(snapshot, compare_fn, depth + 1).await?;
                if method == "toSorted" {
                    Ok(JsValue::array(sorted))
                } else {
                    cell.edit(|d| d.items = sorted);
                    Ok(arr_val)
                }
            }
            "with" => {
                let mut copy = cell.snapshot();
                let len = copy.len() as isize;
                let idx_raw = args.first().map_or(0, |v| v.to_number().trunc() as isize);
                let resolved = if idx_raw < 0 { len + idx_raw } else { idx_raw };
                if resolved < 0 || resolved >= len {
                    return Err(SandboxError::RuntimeError(format!(
                        "RangeError: Invalid index : {idx_raw}"
                    )));
                }
                copy[resolved as usize] = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                Ok(JsValue::array(copy))
            }
            "toSpliced" => {
                let mut copy = cell.snapshot();
                let len = copy.len();
                let start = match args.first() {
                    None | Some(JsValue::Undefined) => 0,
                    Some(v) => {
                        let i = v.to_number() as isize;
                        if i < 0 {
                            (len as isize + i).max(0) as usize
                        } else {
                            (i as usize).min(len)
                        }
                    }
                };
                let delete_count = match args.get(1) {
                    None => len.saturating_sub(start),
                    Some(JsValue::Undefined) if args.len() == 1 => len.saturating_sub(start),
                    Some(v) => (v.to_number().max(0.0) as usize).min(len.saturating_sub(start)),
                };
                let insert_items: Vec<JsValue> = args.into_iter().skip(2).collect();
                let end = (start + delete_count).min(copy.len());
                copy.splice(start..end, insert_items);
                Ok(JsValue::array(copy))
            }
            "copyWithin" => {
                let len = cell.len() as isize;
                let clamp_idx = |v: Option<&JsValue>, default: isize| -> usize {
                    let raw = match v {
                        None | Some(JsValue::Undefined) => default,
                        Some(x) => x.to_number().trunc() as isize,
                    };
                    let resolved = if raw < 0 { len + raw } else { raw };
                    resolved.clamp(0, len) as usize
                };
                let target = clamp_idx(args.first(), 0);
                let start = clamp_idx(args.get(1), 0);
                let end = clamp_idx(args.get(2), len);
                let count = end
                    .saturating_sub(start)
                    .min((len as usize).saturating_sub(target));
                if count > 0 {
                    cell.edit(|d| {
                        let copied: Vec<JsValue> = d.items[start..start + count].to_vec();
                        for (offset, item) in copied.into_iter().enumerate() {
                            if target + offset < d.items.len() {
                                d.items[target + offset] = item;
                            }
                        }
                    });
                }
                Ok(arr_val)
            }
            _ => Err(callee.not_a_function()),
        }
    }

    pub(super) async fn call_array_search_method(
        &self,
        cell: &SharedCell<JsArrayData>,
        method: &str,
        args: Vec<JsValue>,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        let arr_val = JsValue::Array(cell.clone());
        match method {
            "at" => {
                let len = cell.len() as isize;
                let idx = args.first().map_or(0, |v| v.to_number() as isize);
                let resolved = if idx < 0 { len + idx } else { idx };
                if resolved >= 0 && resolved < len {
                    Ok(cell
                        .lock()
                        .items
                        .get(resolved as usize)
                        .cloned()
                        .unwrap_or(JsValue::Undefined))
                } else {
                    Ok(JsValue::Undefined)
                }
            }
            "toLocaleString" => Ok(JsValue::string(self.locale_array(
                &cell.snapshot(),
                &args,
                0,
            )?)),
            "toString" => {
                let mut out = String::new();
                arr_val.write_js_string(&mut out, self.host.memory.room())?;
                Ok(JsValue::string(out))
            }
            "join" => {
                let sep = match args.first() {
                    None | Some(JsValue::Undefined) => ",".to_string(),
                    Some(v) => v.to_js_string(),
                };
                // The text is made in one buffer held to what the run has left,
                // never part by part first: an array holding one large string
                // many times is small, but its text is not.
                let arr = cell.snapshot();
                let room = self.host.memory.room();
                let mut out = String::new();
                for (index, item) in arr.iter().enumerate() {
                    if index > 0 {
                        push_within(&mut out, &sep, room)?;
                    }
                    if !matches!(item, JsValue::Null | JsValue::Undefined) {
                        item.write_js_string(&mut out, room)?;
                    }
                }
                Ok(JsValue::string(out))
            }
            "includes" => {
                let needle = args.first().unwrap_or(&JsValue::Undefined);
                let arr = cell.snapshot();
                let start = args.get(1).map_or(0, |v| {
                    slice_bounds(arr.len(), std::slice::from_ref(v), true).0
                });
                Ok(JsValue::Bool(arr[start..].iter().any(|item| {
                    item.strict_eq(needle)
                        || matches!((item, needle), (JsValue::Number(a), JsValue::Number(b)) if a.is_nan() && b.is_nan())
                })))
            }
            "indexOf" => {
                let needle = args.first().unwrap_or(&JsValue::Undefined);
                let arr = cell.snapshot();
                let start = args.get(1).map_or(0, |v| {
                    slice_bounds(arr.len(), std::slice::from_ref(v), true).0
                });
                let idx = arr[start..]
                    .iter()
                    .position(|item| item.strict_eq(needle))
                    .map_or(-1.0, |i| (start + i) as f64);
                Ok(JsValue::Number(idx))
            }
            "lastIndexOf" => {
                let needle = args.first().unwrap_or(&JsValue::Undefined);
                let arr = cell.snapshot();
                if arr.is_empty() {
                    return Ok(JsValue::Number(-1.0));
                }
                let from = match args.get(1) {
                    None | Some(JsValue::Undefined) => arr.len() - 1,
                    Some(v) => {
                        let i = v.to_number() as isize;
                        let resolved = if i < 0 { arr.len() as isize + i } else { i };
                        if resolved < 0 {
                            return Ok(JsValue::Number(-1.0));
                        }
                        (resolved as usize).min(arr.len() - 1)
                    }
                };
                let idx = arr[..=from]
                    .iter()
                    .rposition(|item| item.strict_eq(needle))
                    .map_or(-1.0, |i| i as f64);
                Ok(JsValue::Number(idx))
            }
            "slice" => {
                let arr = cell.snapshot();
                let (start, end) = slice_bounds(arr.len(), &args, true);
                let slice = if start < end {
                    arr[start..end].to_vec()
                } else {
                    Vec::new()
                };
                Ok(JsValue::array(slice))
            }
            "concat" => {
                let mut total_len = cell.len();
                self.host
                    .memory
                    .ensure_room(total_len.saturating_mul(size_of::<JsValue>()))?;
                for a in &args {
                    let added = match a {
                        JsValue::Array(other) => other.len(),
                        _ => 1,
                    };
                    total_len = total_len.saturating_add(added);
                    self.host
                        .memory
                        .ensure_room(total_len.saturating_mul(size_of::<JsValue>()))?;
                }
                let mut out = Vec::with_capacity(total_len);
                out.extend(cell.snapshot());
                for a in args {
                    match a {
                        JsValue::Array(other) => out.extend(other.snapshot()),
                        other => out.push(other),
                    }
                }
                Ok(JsValue::array(out))
            }
            "flat" => {
                let d = match args.first() {
                    None | Some(JsValue::Undefined) => 1.0,
                    Some(depth) => depth.to_number(),
                };
                let max_depth = if d >= 1.0 { d as usize } else { 0 };
                let arr = cell.snapshot();
                let mut out = Vec::new();
                flatten_into(&mut out, &arr, max_depth, 0, &self.host)?;
                Ok(JsValue::array(out))
            }
            "entries" => Ok(ListIterator::over_array(cell, Part::Entries).into_value()),
            "keys" => Ok(ListIterator::over_array(cell, Part::Keys).into_value()),
            "values" => Ok(ListIterator::over_array(cell, Part::Values).into_value()),
            _ => Err(callee.not_a_function()),
        }
    }

    pub(super) async fn call_array_callback_method(
        &self,
        cell: &SharedCell<JsArrayData>,
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        let arr_val = JsValue::Array(cell.clone());
        match method {
            "flatMap" => {
                let cb = callback(args.first())?;
                let this_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                let arr = cell.snapshot();
                let mut out = Vec::new();
                for (i, item) in arr.iter().enumerate() {
                    self.host.check_budget(1)?;
                    let mapped = self
                        .call_value(
                            cb,
                            this_arg.clone(),
                            vec![item.clone(), JsValue::Number(i as f64), arr_val.clone()],
                            depth,
                            Callee::Callback(cb),
                        )
                        .await?;
                    match mapped {
                        JsValue::Array(inner) => {
                            let added = inner.len();
                            self.host.memory.ensure_room(
                                out.len()
                                    .saturating_add(added)
                                    .saturating_mul(size_of::<JsValue>()),
                            )?;
                            out.extend(inner.snapshot());
                        }
                        other => {
                            self.host.memory.ensure_room(
                                out.len()
                                    .saturating_add(1)
                                    .saturating_mul(size_of::<JsValue>()),
                            )?;
                            out.push(other);
                        }
                    }
                }
                Ok(JsValue::array(out))
            }
            "map" => {
                let cb = callback(args.first())?;
                let this_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                let arr = cell.snapshot();
                let mut out = Vec::with_capacity(arr.len());
                for (i, item) in arr.iter().enumerate() {
                    self.host.check_budget(1)?;
                    let mapped = self
                        .call_value(
                            cb,
                            this_arg.clone(),
                            vec![item.clone(), JsValue::Number(i as f64), arr_val.clone()],
                            depth,
                            Callee::Callback(cb),
                        )
                        .await?;
                    out.push(mapped);
                }
                Ok(JsValue::array(out))
            }
            "filter" => {
                let cb = callback(args.first())?;
                let this_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                let arr = cell.snapshot();
                let mut out = Vec::new();
                for (i, item) in arr.iter().enumerate() {
                    self.host.check_budget(1)?;
                    let keep = self
                        .call_value(
                            cb,
                            this_arg.clone(),
                            vec![item.clone(), JsValue::Number(i as f64), arr_val.clone()],
                            depth,
                            Callee::Callback(cb),
                        )
                        .await?;
                    if keep.is_truthy() {
                        out.push(item.clone());
                    }
                }
                Ok(JsValue::array(out))
            }
            "reduce" => {
                let cb = callback(args.first())?;
                let arr = cell.snapshot();
                let (mut acc, start_idx) = if let Some(init) = args.get(1) {
                    (init.clone(), 0usize)
                } else if let Some(first) = arr.first() {
                    (first.clone(), 1usize)
                } else {
                    return Err(SandboxError::RuntimeError(
                        "TypeError: Reduce of empty array with no initial value".to_string(),
                    ));
                };
                for (i, item) in arr.iter().enumerate().skip(start_idx) {
                    self.host.check_budget(1)?;
                    acc = self
                        .call_value(
                            cb,
                            JsValue::Undefined,
                            vec![
                                acc,
                                item.clone(),
                                JsValue::Number(i as f64),
                                arr_val.clone(),
                            ],
                            depth,
                            Callee::Callback(cb),
                        )
                        .await?;
                }
                Ok(acc)
            }
            "reduceRight" => {
                let cb = callback(args.first())?;
                let arr = cell.snapshot();
                let (mut acc, end_len) = if let Some(init) = args.get(1) {
                    (init.clone(), arr.len())
                } else if let Some(last) = arr.last() {
                    (last.clone(), arr.len() - 1)
                } else {
                    return Err(SandboxError::RuntimeError(
                        "TypeError: Reduce of empty array with no initial value".to_string(),
                    ));
                };
                for (i, item) in arr[..end_len].iter().enumerate().rev() {
                    self.host.check_budget(1)?;
                    acc = self
                        .call_value(
                            cb,
                            JsValue::Undefined,
                            vec![
                                acc,
                                item.clone(),
                                JsValue::Number(i as f64),
                                arr_val.clone(),
                            ],
                            depth,
                            Callee::Callback(cb),
                        )
                        .await?;
                }
                Ok(acc)
            }
            "find" | "findIndex" => {
                let cb = callback(args.first())?;
                let this_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                let arr = cell.snapshot();
                for (i, item) in arr.iter().enumerate() {
                    self.host.check_budget(1)?;
                    if self
                        .call_value(
                            cb,
                            this_arg.clone(),
                            vec![item.clone(), JsValue::Number(i as f64), arr_val.clone()],
                            depth,
                            Callee::Callback(cb),
                        )
                        .await?
                        .is_truthy()
                    {
                        return Ok(if method == "find" {
                            item.clone()
                        } else {
                            JsValue::Number(i as f64)
                        });
                    }
                }
                Ok(if method == "find" {
                    JsValue::Undefined
                } else {
                    JsValue::Number(-1.0)
                })
            }
            "findLast" | "findLastIndex" => {
                let cb = callback(args.first())?;
                let this_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                let arr = cell.snapshot();
                for (i, item) in arr.iter().enumerate().rev() {
                    self.host.check_budget(1)?;
                    if self
                        .call_value(
                            cb,
                            this_arg.clone(),
                            vec![item.clone(), JsValue::Number(i as f64), arr_val.clone()],
                            depth,
                            Callee::Callback(cb),
                        )
                        .await?
                        .is_truthy()
                    {
                        return Ok(if method == "findLast" {
                            item.clone()
                        } else {
                            JsValue::Number(i as f64)
                        });
                    }
                }
                Ok(if method == "findLast" {
                    JsValue::Undefined
                } else {
                    JsValue::Number(-1.0)
                })
            }
            "some" => {
                let cb = callback(args.first())?;
                let this_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                let arr = cell.snapshot();
                for (i, item) in arr.iter().enumerate() {
                    self.host.check_budget(1)?;
                    if self
                        .call_value(
                            cb,
                            this_arg.clone(),
                            vec![item.clone(), JsValue::Number(i as f64), arr_val.clone()],
                            depth,
                            Callee::Callback(cb),
                        )
                        .await?
                        .is_truthy()
                    {
                        return Ok(JsValue::Bool(true));
                    }
                }
                Ok(JsValue::Bool(false))
            }
            "every" => {
                let cb = callback(args.first())?;
                let this_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                let arr = cell.snapshot();
                for (i, item) in arr.iter().enumerate() {
                    self.host.check_budget(1)?;
                    if !self
                        .call_value(
                            cb,
                            this_arg.clone(),
                            vec![item.clone(), JsValue::Number(i as f64), arr_val.clone()],
                            depth,
                            Callee::Callback(cb),
                        )
                        .await?
                        .is_truthy()
                    {
                        return Ok(JsValue::Bool(false));
                    }
                }
                Ok(JsValue::Bool(true))
            }
            "forEach" => {
                let cb = callback(args.first())?;
                let this_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                let arr = cell.snapshot();
                for (i, item) in arr.iter().enumerate() {
                    self.host.check_budget(1)?;
                    let _ = self
                        .call_value(
                            cb,
                            this_arg.clone(),
                            vec![item.clone(), JsValue::Number(i as f64), arr_val.clone()],
                            depth,
                            Callee::Callback(cb),
                        )
                        .await?;
                }
                Ok(JsValue::Undefined)
            }
            _ => Err(callee.not_a_function()),
        }
    }

    pub(super) async fn sort_items(
        &self,
        items: Vec<JsValue>,
        compare_fn: Option<&JsValue>,
        depth: usize,
    ) -> Result<Vec<JsValue>, SandboxError> {
        let mut defined = Vec::with_capacity(items.len());
        let mut undef_count = 0usize;
        for item in items {
            if matches!(item, JsValue::Undefined) {
                undef_count += 1;
            } else {
                defined.push(item);
            }
        }
        match compare_fn {
            None => {
                let mut keyed = Vec::with_capacity(defined.len());
                for item in defined {
                    keyed.push((item.shared_text(), item));
                    self.host.check_budget(1)?;
                }
                let mut sorted = in_order_of_texts(&keyed)?;
                sorted.resize(sorted.len() + undef_count, JsValue::Undefined);
                Ok(sorted)
            }
            Some(cb) => {
                let mut sorted = self.merge_sort(defined, cb, depth).await?;
                sorted.resize(sorted.len() + undef_count, JsValue::Undefined);
                Ok(sorted)
            }
        }
    }

    pub(super) fn merge_sort<'a>(
        &'a self,
        mut items: Vec<JsValue>,
        cb: &'a JsValue,
        depth: usize,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<JsValue>, SandboxError>> + Send + 'a>> {
        Box::pin(async move {
            if items.len() <= 1 {
                return Ok(items);
            }
            let mid = items.len() / 2;
            let right = items.split_off(mid);
            let left = self.merge_sort(items, cb, depth).await?;
            let right = self.merge_sort(right, cb, depth).await?;
            let mut merged = Vec::with_capacity(left.len() + right.len());
            let mut li = 0usize;
            let mut ri = 0usize;
            while li < left.len() && ri < right.len() {
                self.host.check_budget(1)?;
                let cmp = self
                    .call_value(
                        cb,
                        JsValue::Undefined,
                        vec![left[li].clone(), right[ri].clone()],
                        depth,
                        Callee::Callback(cb),
                    )
                    .await?
                    .to_number();
                // Stable: keep left element first when cmp <= 0 or NaN.
                if cmp > 0.0 {
                    merged.push(right[ri].clone());
                    ri += 1;
                } else {
                    merged.push(left[li].clone());
                    li += 1;
                }
            }
            merged.extend_from_slice(&left[li..]);
            merged.extend_from_slice(&right[ri..]);
            Ok(merged)
        })
    }

    pub(super) fn prepare_json_value<'a>(
        &'a self,
        holder: &'a JsValue,
        key: &'a str,
        mut value: JsValue,
        options: JsonPrepareOptions<'a>,
        visited: &'a mut Vec<usize>,
        depth: usize,
    ) -> Pin<Box<dyn Future<Output = Result<JsValue, SandboxError>> + Send + 'a>> {
        Box::pin(async move {
            self.check_depth(depth)?;
            self.host.check_budget(1)?;
            if let JsValue::Object(cell) = &value {
                if has_property_in_chain(cell, "toJSON") {
                    let to_json_fn = self.get_property_async(&value, "toJSON", depth + 1).await?;
                    if to_json_fn.is_function() {
                        value = self
                            .call_value(
                                &to_json_fn,
                                value.clone(),
                                vec![JsValue::string(key)],
                                depth + 1,
                                Callee::Callback(&to_json_fn),
                            )
                            .await?;
                    }
                }
            }
            if let Some(rep) = options.replacer {
                value = self
                    .call_value(
                        rep,
                        holder.clone(),
                        vec![JsValue::string(key), value],
                        depth + 1,
                        Callee::Callback(rep),
                    )
                    .await?;
            }
            match value {
                JsValue::Array(cell) => {
                    let addr = cell.addr();
                    if visited.contains(&addr) {
                        return Err(SandboxError::RuntimeError(
                            "TypeError: Converting circular structure to JSON".to_string(),
                        ));
                    }
                    visited.push(addr);
                    let holder_val = JsValue::Array(cell.clone());
                    let items = cell.snapshot();
                    let mut out = Vec::with_capacity(items.len());
                    for (i, item) in items.into_iter().enumerate() {
                        let k = i.to_string();
                        let next = self
                            .prepare_json_value(&holder_val, &k, item, options, visited, depth + 1)
                            .await?;
                        out.push(next);
                    }
                    visited.pop();
                    Ok(JsValue::array(out))
                }
                JsValue::Object(cell) => {
                    let addr = cell.addr();
                    if visited.contains(&addr) {
                        return Err(SandboxError::RuntimeError(
                            "TypeError: Converting circular structure to JSON".to_string(),
                        ));
                    }
                    visited.push(addr);
                    let holder_val = JsValue::Object(cell.clone());
                    let entries: Vec<(String, JsValue)> = if let Some(names) = options.whitelist {
                        let object = cell.lock();
                        let entries = names.entries_of(&object)?.into_iter();
                        entries
                            .map(|(name, item)| (name.to_string(), item.clone()))
                            .collect()
                    } else {
                        cell.lock()
                            .enumerable_entries_cloned()
                            .into_iter()
                            .filter(|(k, _)| !is_symbol_property_key(k))
                            .collect()
                    };
                    let mut out = JsObjectData::new();
                    for (k, v) in entries {
                        let next = self
                            .prepare_json_value(&holder_val, &k, v, options, visited, depth + 1)
                            .await?;
                        if !matches!(
                            next,
                            JsValue::Undefined | JsValue::Function(_) | JsValue::Symbol(_)
                        ) {
                            out.insert(k, next);
                        }
                    }
                    visited.pop();
                    Ok(JsValue::object_data(out))
                }
                other => Ok(other),
            }
        })
    }

    pub(super) fn revive_json_value<'a>(
        &'a self,
        holder: &'a JsValue,
        key: &'a str,
        reviver: &'a JsValue,
        depth: usize,
    ) -> Pin<Box<dyn Future<Output = Result<JsValue, SandboxError>> + Send + 'a>> {
        Box::pin(async move {
            self.check_depth(depth)?;
            let key_val = JsValue::string(key);
            let val = self.get_index_async(holder, &key_val, depth + 1).await?;
            match &val {
                JsValue::Array(cell) => {
                    let len = cell.len();
                    for i in 0..len {
                        let k = i.to_string();
                        let revived = self.revive_json_value(&val, &k, reviver, depth + 1).await?;
                        cell.edit(|d| {
                            if i < d.items.len() {
                                d.items[i] = revived;
                            }
                        });
                    }
                }
                JsValue::Object(cell) => {
                    let keys = cell.lock().enumerable_keys_cloned();
                    for k in keys {
                        let revived = self.revive_json_value(&val, &k, reviver, depth + 1).await?;
                        if matches!(revived, JsValue::Undefined) {
                            cell.edit(|d| {
                                d.remove(&k);
                            });
                        } else {
                            cell.insert(k, revived);
                        }
                    }
                }
                _ => {}
            }
            self.call_value(
                reviver,
                holder.clone(),
                vec![JsValue::string(key), val],
                depth + 1,
                Callee::Callback(reviver),
            )
            .await
        })
    }
}

/// The values of `items` in the order of their texts, those with the same text in the order they
/// have. Merged by hand: no sort of the standard library can be left before its end.
fn in_order_of_texts(items: &[(Shared<String>, JsValue)]) -> Result<Vec<JsValue>, SandboxError> {
    let mut order: Vec<usize> = (0..items.len()).collect();
    let mut merged = Vec::with_capacity(order.len());
    let mut sorted = 1;
    while sorted < order.len() {
        merged.clear();
        for two in order.chunks(2 * sorted) {
            let (mut left, mut right) = two.split_at(sorted.min(two.len()));
            while let ([first, left_rest @ ..], [second, right_rest @ ..]) = (left, right) {
                if comes_after(&items[*first].0, &items[*second].0)? {
                    merged.push(*second);
                    right = right_rest;
                } else {
                    merged.push(*first);
                    left = left_rest;
                }
            }
            merged.extend_from_slice(left);
            merged.extend_from_slice(right);
        }
        std::mem::swap(&mut order, &mut merged);
        sorted *= 2;
    }
    Ok(order.into_iter().map(|at| items[at].1.clone()).collect())
}

/// Whether the text `a` comes after `b` in JavaScript's order.
fn comes_after(a: &Shared<String>, b: &Shared<String>) -> Result<bool, SandboxError> {
    if Shared::ptr_eq(a, b) {
        return Ok(false);
    }
    clock::read(a.len().min(b.len()))?;
    Ok(utf16_cmp(a, b) == Ordering::Greater)
}
