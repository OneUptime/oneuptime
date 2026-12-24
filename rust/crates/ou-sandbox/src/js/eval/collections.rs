//! `Map`, `Set`, `Reflect`, `TypedArray`, `DataView`, and `Buffer` namespace methods.

use super::*;

impl Evaluator {
    /// Checks memory room, allocates a zero-filled `ArrayBuffer` tracked in `MemoryTracker`,
    /// and verifies the post-allocation memory budget.
    pub(super) fn alloc_zeroed_array_buffer(
        &self,
        byte_len: usize,
    ) -> Result<ArrayBufferCell, SandboxError> {
        self.host
            .memory
            .ensure_room(byte_len.saturating_add(Tracked::<Vec<u8>>::HOLDER_BYTES))?;
        let cell = heap::new_array_buffer(vec![0u8; byte_len]);
        self.host.memory.check()?;
        Ok(cell)
    }

    /// Checks memory room and wraps `bytes` in a tracked `ArrayBufferCell`.
    pub(super) fn alloc_array_buffer(
        &self,
        bytes: Vec<u8>,
    ) -> Result<ArrayBufferCell, SandboxError> {
        self.host.memory.ensure_room(
            bytes
                .capacity()
                .saturating_add(Tracked::<Vec<u8>>::HOLDER_BYTES),
        )?;
        let cell = heap::new_array_buffer(bytes);
        self.host.memory.check()?;
        Ok(cell)
    }

    /// Sets the value of `key` in a `Map` or a `Set`.
    pub(super) fn set_entry<V>(
        &self,
        cell: &Mutex<Tracked<EntryTable<V>>>,
        key: JsValue,
        value: V,
    ) -> Result<(), SandboxError>
    where
        EntryTable<V>: Footprint,
    {
        self.check_key(&key)?;
        let mut table = cell.lock();
        self.host.memory.ensure_room(table.growth())?;
        let previous = table.edit(|table| table.insert(key, value));
        drop(table);
        drop(previous);
        self.host.memory.check()
    }

    /// Deletes the entry of `key`. Gives whether there was one.
    fn delete_entry<V>(
        &self,
        cell: &Mutex<Tracked<EntryTable<V>>>,
        key: &JsValue,
    ) -> Result<bool, SandboxError>
    where
        EntryTable<V>: Footprint,
    {
        self.check_key(key)?;
        let removed = cell.lock().edit(|table| table.remove(key));
        Ok(removed.is_some())
    }

    /// Charges what it takes to look up `key`.
    fn check_key(&self, key: &JsValue) -> Result<(), SandboxError> {
        const BYTES_PER_STEP: usize = 64;
        let bytes = match key {
            JsValue::String(text) => text.len(),
            JsValue::Bytes(bytes) => bytes.len(),
            _ => 0,
        };
        self.host.check_budget((1 + bytes / BYTES_PER_STEP) as u64)
    }

    /// The items a collection is made of, given its constructor's arguments.
    pub(super) async fn items_for(
        &self,
        args: Vec<JsValue>,
        depth: usize,
    ) -> Result<Vec<JsValue>, SandboxError> {
        let Some(source) = args
            .into_iter()
            .next()
            .filter(|source| !matches!(source, JsValue::Undefined | JsValue::Null))
        else {
            return Ok(Vec::new());
        };
        let items = self
            .iterated_async(source.clone(), false, depth + 1)
            .await?;
        items.ok_or_else(|| not_iterable_value(&source))
    }

    /// `new Map(entries)`, or `new WeakMap(entries)`.
    pub(super) async fn construct_map(
        &self,
        is_weak: bool,
        args: Vec<JsValue>,
        depth: usize,
    ) -> Result<JsValue, SandboxError> {
        let cell = heap::new_map_cell();
        for entry in self.items_for(args, depth).await? {
            if !entry.is_object() {
                return Err(SandboxError::RuntimeError(format!(
                    "TypeError: Iterator value {} is not an entry object",
                    entry.to_js_string()
                )));
            }
            let key = self
                .get_index_async(&entry, &JsValue::Number(0.0), depth + 1)
                .await?;
            let value = self
                .get_index_async(&entry, &JsValue::Number(1.0), depth + 1)
                .await?;
            if is_weak {
                check_weak_key(&key)?;
            }
            self.set_entry(&cell, key, value)?;
        }
        Ok(JsValue::Native(if is_weak {
            NativeHandle::WeakMap(cell)
        } else {
            NativeHandle::Map(cell)
        }))
    }

    /// `new Set(values)`, or `new WeakSet(values)`.
    pub(super) async fn construct_set(
        &self,
        is_weak: bool,
        args: Vec<JsValue>,
        depth: usize,
    ) -> Result<JsValue, SandboxError> {
        let cell = heap::new_set_cell();
        for value in self.items_for(args, depth).await? {
            if is_weak {
                check_weak_value(&value)?;
            }
            self.set_entry(&cell, value, ())?;
        }
        Ok(JsValue::Native(if is_weak {
            NativeHandle::WeakSet(cell)
        } else {
            NativeHandle::Set(cell)
        }))
    }

    /// Charges fuel proportional to `count` scanned items in bounded chunks of 64.
    pub(super) fn charge_scan_count(&self, mut count: usize) -> Result<(), SandboxError> {
        while count > 0 {
            let step = count.min(64);
            self.host.check_budget(step as u64)?;
            count -= step;
        }
        Ok(())
    }

    pub(super) async fn call_map_method(
        &self,
        cell: &MapCell,
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        let first = args.first().unwrap_or(&JsValue::Undefined);
        Ok(match method {
            "get" => {
                self.check_key(first)?;
                cell.lock()
                    .get(first)
                    .cloned()
                    .unwrap_or(JsValue::Undefined)
            }
            "has" => {
                self.check_key(first)?;
                JsValue::Bool(cell.lock().contains_key(first))
            }
            "set" => {
                let value = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                self.set_entry(cell, first.clone(), value)?;
                JsValue::Native(NativeHandle::Map(Arc::clone(cell)))
            }
            "delete" => JsValue::Bool(self.delete_entry(cell, first)?),
            "clear" => {
                let dropped = cell.lock().edit(EntryTable::clear);
                drop(dropped);
                JsValue::Undefined
            }
            "keys" => ListIterator::over_map(cell, Part::Keys).into_value(),
            "values" => ListIterator::over_map(cell, Part::Values).into_value(),
            "entries" => ListIterator::over_map(cell, Part::Entries).into_value(),
            "forEach" => {
                let callback = callback(args.first())?.clone();
                let this = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                let mut cursor = Cursor::default();
                loop {
                    self.host.check_budget(1)?;
                    let next = cell
                        .lock()
                        .next(&mut cursor)
                        .map(|(key, value)| (key.clone(), value.clone()));
                    let Some((key, value)) = next else {
                        return Ok(JsValue::Undefined);
                    };
                    let map = JsValue::Native(NativeHandle::Map(Arc::clone(cell)));
                    self.call_value(
                        &callback,
                        this.clone(),
                        vec![value, key, map],
                        depth + 1,
                        Callee::Callback(&callback),
                    )
                    .await?;
                }
            }
            _ => return Err(callee.not_a_function()),
        })
    }

    pub(super) async fn call_set_method(
        &self,
        cell: &SetCell,
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        let first = args.first().unwrap_or(&JsValue::Undefined);
        Ok(match method {
            "has" => {
                self.check_key(first)?;
                JsValue::Bool(cell.lock().contains_key(first))
            }
            "add" => {
                self.set_entry(cell, first.clone(), ())?;
                JsValue::Native(NativeHandle::Set(Arc::clone(cell)))
            }
            "delete" => JsValue::Bool(self.delete_entry(cell, first)?),
            "clear" => {
                let dropped = cell.lock().edit(EntryTable::clear);
                drop(dropped);
                JsValue::Undefined
            }
            "keys" | "values" => ListIterator::over_set(cell, Part::Values).into_value(),
            "entries" => ListIterator::over_set(cell, Part::Entries).into_value(),
            "forEach" => {
                let callback = callback(args.first())?.clone();
                let this = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                let mut cursor = Cursor::default();
                loop {
                    self.host.check_budget(1)?;
                    let next = cell
                        .lock()
                        .next(&mut cursor)
                        .map(|(value, ())| value.clone());
                    let Some(value) = next else {
                        return Ok(JsValue::Undefined);
                    };
                    let set = JsValue::Native(NativeHandle::Set(Arc::clone(cell)));
                    self.call_value(
                        &callback,
                        this.clone(),
                        vec![value.clone(), value, set],
                        depth + 1,
                        Callee::Callback(&callback),
                    )
                    .await?;
                }
            }
            "union"
            | "intersection"
            | "difference"
            | "symmetricDifference"
            | "isSubsetOf"
            | "isSupersetOf"
            | "isDisjointFrom" => {
                self.compare_sets(cell, method, first.clone(), depth)
                    .await?
            }
            _ => return Err(callee.not_a_function()),
        })
    }

    /// The methods of a `Set` that take another one, or what can be gone
    /// through like one.
    async fn compare_sets(
        &self,
        cell: &SetCell,
        method: &str,
        other: JsValue,
        depth: usize,
    ) -> Result<JsValue, SandboxError> {
        let others = heap::new_set_cell();
        let values = match &other {
            JsValue::Native(NativeHandle::Map(map)) => {
                Some(ListIterator::over_map(map, Part::Keys).collect())
            }
            _ => self.iterated_async(other.clone(), false, depth + 1).await?,
        };
        let Some(values) = values else {
            return Err(SandboxError::RuntimeError(format!(
                "TypeError: {} is not iterable",
                other.to_js_string()
            )));
        };
        for value in values {
            self.set_entry(&others, value, ())?;
        }
        let mine: Vec<JsValue> = ListIterator::over_set(cell, Part::Values).collect();
        let theirs: Vec<JsValue> = ListIterator::over_set(&others, Part::Values).collect();
        self.charge_scan_count(mine.len().saturating_add(theirs.len()))?;
        let is_mine = |value: &JsValue| cell.lock().contains_key(value);
        let is_theirs = |value: &JsValue| others.lock().contains_key(value);
        let kept: Vec<JsValue> = match method {
            "isSubsetOf" => return Ok(JsValue::Bool(mine.iter().all(is_theirs))),
            "isSupersetOf" => return Ok(JsValue::Bool(theirs.iter().all(is_mine))),
            "isDisjointFrom" => return Ok(JsValue::Bool(!mine.iter().any(is_theirs))),
            "union" => mine.into_iter().chain(theirs).collect(),
            "intersection" if mine.len() <= theirs.len() => {
                mine.into_iter().filter(is_theirs).collect()
            }
            "intersection" => theirs.into_iter().filter(is_mine).collect(),
            "difference" => mine.into_iter().filter(|value| !is_theirs(value)).collect(),
            _ => {
                let only_mine: Vec<JsValue> =
                    mine.into_iter().filter(|value| !is_theirs(value)).collect();
                let only_theirs = theirs.into_iter().filter(|value| !is_mine(value));
                only_mine.into_iter().chain(only_theirs).collect()
            }
        };
        let result = heap::new_set_cell();
        for value in kept {
            self.set_entry(&result, value, ())?;
        }
        Ok(JsValue::Native(NativeHandle::Set(result)))
    }

    /// The methods of a `WeakMap` and a `WeakSet`.
    pub(super) fn call_weak_collection_method(
        &self,
        handle: &NativeHandle,
        method: &str,
        args: Vec<JsValue>,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        let first = args.first().unwrap_or(&JsValue::Undefined);
        Ok(match (handle, method) {
            (NativeHandle::WeakMap(cell), "get") => cell
                .lock()
                .get(first)
                .cloned()
                .unwrap_or(JsValue::Undefined),
            (NativeHandle::WeakMap(cell), "has") => JsValue::Bool(cell.lock().contains_key(first)),
            (NativeHandle::WeakSet(cell), "has") => JsValue::Bool(cell.lock().contains_key(first)),
            (NativeHandle::WeakMap(cell), "delete") => {
                JsValue::Bool(self.delete_entry(cell, first)?)
            }
            (NativeHandle::WeakSet(cell), "delete") => {
                JsValue::Bool(self.delete_entry(cell, first)?)
            }
            (NativeHandle::WeakMap(cell), "set") => {
                check_weak_key(first)?;
                let value = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                self.set_entry(cell, first.clone(), value)?;
                JsValue::Native(handle.clone())
            }
            (NativeHandle::WeakSet(cell), "add") => {
                check_weak_value(first)?;
                self.set_entry(cell, first.clone(), ())?;
                JsValue::Native(handle.clone())
            }
            _ => return Err(callee.not_a_function()),
        })
    }

    pub(super) async fn call_reflect_method(
        &self,
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        match method {
            "get" => {
                let target = args.first().unwrap_or(&JsValue::Undefined);
                let key = args.get(1).unwrap_or(&JsValue::Undefined);
                self.get_index_async(target, key, depth + 1).await
            }
            "set" => {
                let target = args.first().unwrap_or(&JsValue::Undefined);
                let key = args.get(1).unwrap_or(&JsValue::Undefined);
                let val = args.get(2).cloned().unwrap_or(JsValue::Undefined);
                self.set_index_async(target, key, val, 1, depth + 1).await?;
                Ok(JsValue::Bool(true))
            }
            "has" => {
                let target = args.first().unwrap_or(&JsValue::Undefined);
                let key = args.get(1).unwrap_or(&JsValue::Undefined);
                self.apply_binary_op_async(BinOp::In, key, target, depth + 1)
                    .await
            }
            "deleteProperty" => {
                let target = args.first().unwrap_or(&JsValue::Undefined);
                let key = args.get(1).unwrap_or(&JsValue::Undefined).to_property_key();
                Ok(JsValue::Bool(delete_property(target, &key)))
            }
            "ownKeys" => {
                let target = args.first().unwrap_or(&JsValue::Undefined);
                match target {
                    JsValue::Object(cell) => Ok(JsValue::array(
                        cell.lock()
                            .all_own_keys_cloned()
                            .into_iter()
                            .filter(|k| private_name(k).is_none())
                            .map(|k| match JsSymbol::from_property_key(&k) {
                                Some(sym) => JsValue::Symbol(sym),
                                None => JsValue::string(k),
                            })
                            .collect(),
                    )),
                    JsValue::Array(cell) => {
                        let mut keys = self.names_of_places(cell.len())?;
                        keys.push(JsValue::string("length"));
                        Ok(JsValue::array(keys))
                    }
                    _ => Err(SandboxError::RuntimeError(
                        "TypeError: Reflect.ownKeys called on non-object".to_string(),
                    )),
                }
            }
            "apply" => {
                let func = args.first().unwrap_or(&JsValue::Undefined);
                let this_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                let arg_list = match args.get(2) {
                    Some(JsValue::Array(cell)) => cell.snapshot(),
                    Some(other) => self
                        .iterated_async(other.clone(), false, depth + 1)
                        .await?
                        .unwrap_or_default(),
                    None => Vec::new(),
                };
                self.call_value(func, this_arg, arg_list, depth + 1, Callee::Callback(func))
                    .await
            }
            "construct" => {
                let target = args.first().cloned().unwrap_or(JsValue::Undefined);
                let arg_list = match args.get(1) {
                    Some(JsValue::Array(cell)) => cell.snapshot(),
                    Some(other) => self
                        .iterated_async(other.clone(), false, depth + 1)
                        .await?
                        .unwrap_or_default(),
                    None => Vec::new(),
                };
                let dummy = Expr::Ident("Reflect.construct".to_string());
                Box::pin(self.eval_new(&dummy, target, arg_list, depth + 1)).await
            }
            "getPrototypeOf" => {
                Box::pin(self.call_native_method(
                    &NativeHandle::ObjectNs,
                    "getPrototypeOf",
                    args,
                    depth + 1,
                    callee,
                ))
                .await
            }
            "setPrototypeOf" => {
                let _ = Box::pin(self.call_native_method(
                    &NativeHandle::ObjectNs,
                    "setPrototypeOf",
                    args,
                    depth + 1,
                    callee,
                ))
                .await?;
                Ok(JsValue::Bool(true))
            }
            "defineProperty" => {
                let target = args.first().cloned().unwrap_or(JsValue::Undefined);
                let key = args.get(1).unwrap_or(&JsValue::Undefined).to_property_key();
                let desc = args.get(2).cloned().unwrap_or(JsValue::Undefined);
                if let JsValue::Object(cell) = target {
                    apply_property_descriptor(&cell, key, desc)?;
                    Ok(JsValue::Bool(true))
                } else {
                    Ok(JsValue::Bool(false))
                }
            }
            "getOwnPropertyDescriptor" => {
                let target = args.first().unwrap_or(&JsValue::Undefined);
                let key = args.get(1).unwrap_or(&JsValue::Undefined).to_property_key();
                Ok(build_property_descriptor(target, &key))
            }
            "isExtensible" => {
                Box::pin(self.call_native_method(
                    &NativeHandle::ObjectNs,
                    "isExtensible",
                    args,
                    depth + 1,
                    callee,
                ))
                .await
            }
            "preventExtensions" => {
                let _ = Box::pin(self.call_native_method(
                    &NativeHandle::ObjectNs,
                    "preventExtensions",
                    args,
                    depth + 1,
                    callee,
                ))
                .await?;
                Ok(JsValue::Bool(true))
            }
            _ => Err(callee.not_a_function()),
        }
    }

    pub(super) async fn construct_typed_array(
        &self,
        kind: TypedArrayKind,
        args: Vec<JsValue>,
        depth: usize,
    ) -> Result<JsValue, SandboxError> {
        let bpe = kind.bytes_per_element();
        match args.first() {
            None | Some(JsValue::Undefined) => {
                let buffer = self.alloc_zeroed_array_buffer(0)?;
                Ok(JsValue::Native(NativeHandle::TypedArray(Counted::shared(
                    TypedArrayData {
                        kind,
                        buffer,
                        byte_offset: 0,
                        length: 0,
                    },
                ))))
            }
            Some(JsValue::Native(NativeHandle::ArrayBuffer(buf))) => {
                let total = buf.lock().len();
                let byte_offset = args
                    .get(1)
                    .map_or(0, |v| v.to_number().max(0.0).trunc() as usize);
                if byte_offset > total || !byte_offset.is_multiple_of(bpe) {
                    return Err(SandboxError::RuntimeError(
                        "RangeError: Invalid typed array byteOffset".to_string(),
                    ));
                }
                let length = match args.get(2) {
                    None | Some(JsValue::Undefined) => (total - byte_offset) / bpe,
                    Some(v) => v.to_number().max(0.0).trunc() as usize,
                };
                if byte_offset.saturating_add(length.saturating_mul(bpe)) > total {
                    return Err(SandboxError::RuntimeError(
                        "RangeError: Invalid typed array length".to_string(),
                    ));
                }
                Ok(JsValue::Native(NativeHandle::TypedArray(Counted::shared(
                    TypedArrayData {
                        kind,
                        buffer: Arc::clone(buf),
                        byte_offset,
                        length,
                    },
                ))))
            }
            Some(JsValue::Number(n)) => {
                let len = if n.is_finite() && *n >= 0.0 {
                    n.trunc() as usize
                } else {
                    return Err(SandboxError::RuntimeError(
                        "RangeError: Invalid typed array length".to_string(),
                    ));
                };
                let byte_len = len.saturating_mul(bpe);
                let buffer = self.alloc_zeroed_array_buffer(byte_len)?;
                Ok(JsValue::Native(NativeHandle::TypedArray(Counted::shared(
                    TypedArrayData {
                        kind,
                        buffer,
                        byte_offset: 0,
                        length: len,
                    },
                ))))
            }
            Some(other) => {
                let items = self
                    .iterated_async(other.clone(), false, depth + 1)
                    .await?
                    .unwrap_or_default();
                self.typed_array_from_values(kind, &items)
            }
        }
    }

    pub(super) fn typed_array_from_values(
        &self,
        kind: TypedArrayKind,
        values: &[JsValue],
    ) -> Result<JsValue, SandboxError> {
        let bpe = kind.bytes_per_element();
        let byte_len = values.len().saturating_mul(bpe);
        self.host
            .memory
            .ensure_room(byte_len.saturating_add(Tracked::<Vec<u8>>::HOLDER_BYTES))?;
        let mut bytes = vec![0u8; byte_len];
        for (i, v) in values.iter().enumerate() {
            clock::walk(1)?;
            kind.write_element(&mut bytes, 0, i, v);
        }
        let buffer = self.alloc_array_buffer(bytes)?;
        Ok(JsValue::Native(NativeHandle::TypedArray(Counted::shared(
            TypedArrayData {
                kind,
                buffer,
                byte_offset: 0,
                length: values.len(),
            },
        ))))
    }

    pub(super) async fn call_typed_array_method(
        &self,
        ta: &Arc<Counted<TypedArrayData>>,
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        match method {
            "slice" => {
                let (start, end) = slice_bounds(ta.length, &args, true);
                let count = end.saturating_sub(start);
                self.charge_scan_count(count)?;
                self.host
                    .memory
                    .ensure_room(count.saturating_mul(size_of::<JsValue>()))?;
                let vals: Vec<JsValue> = {
                    let bytes = ta.buffer.lock();
                    (start..end)
                        .map(|i| ta.kind.read_element(&bytes, ta.byte_offset, i))
                        .collect()
                };
                self.typed_array_from_values(ta.kind, &vals)
            }
            "keys" | "values" | "entries" => {
                let part = match method {
                    "keys" => Part::Keys,
                    "values" => Part::Values,
                    _ => Part::Entries,
                };
                let list = JsValue::Native(NativeHandle::TypedArray(Arc::clone(ta)));
                self.iterator_of_items(list, part)
            }
            "subarray" => {
                let (start, end) = slice_bounds(ta.length, &args, true);
                let bpe = ta.kind.bytes_per_element();
                Ok(JsValue::Native(NativeHandle::TypedArray(Counted::shared(
                    TypedArrayData {
                        kind: ta.kind,
                        buffer: Arc::clone(&ta.buffer),
                        byte_offset: ta.byte_offset + start * bpe,
                        length: end.saturating_sub(start),
                    },
                ))))
            }
            "set" => {
                let src = args.first().cloned().unwrap_or(JsValue::Undefined);
                let offset = args
                    .get(1)
                    .map_or(0, |v| v.to_number().max(0.0).trunc() as usize);
                let items = self
                    .iterated_async(src, false, depth + 1)
                    .await?
                    .unwrap_or_default();
                if offset.saturating_add(items.len()) > ta.length {
                    return Err(SandboxError::RuntimeError(
                        "RangeError: offset is out of bounds".to_string(),
                    ));
                }
                self.charge_scan_count(items.len())?;
                let mut bytes = ta.buffer.lock();
                let slice = bytes.slice_mut();
                for (i, item) in items.iter().enumerate() {
                    clock::walk(1)?;
                    ta.kind
                        .write_element(slice, ta.byte_offset, offset + i, item);
                }
                Ok(JsValue::Undefined)
            }
            "fill" => {
                let val = match args.first() {
                    Some(value @ JsValue::BigInt(_)) => value.clone(),
                    value => JsValue::Number(value.map_or(0.0, JsValue::to_number)),
                };
                let slice_args: Vec<JsValue> = args.into_iter().skip(1).collect();
                let (start, end) = slice_bounds(ta.length, &slice_args, true);
                self.charge_scan_count(end.saturating_sub(start))?;
                let mut bytes = ta.buffer.lock();
                let slice = bytes.slice_mut();
                for i in start..end {
                    ta.kind.write_element(slice, ta.byte_offset, i, &val);
                }
                Ok(JsValue::Native(NativeHandle::TypedArray(Arc::clone(ta))))
            }
            "map" => {
                let cb = callback(args.first())?.clone();
                self.charge_scan_count(ta.length)?;
                self.host
                    .memory
                    .ensure_room(ta.length.saturating_mul(size_of::<JsValue>()))?;
                let snapshot: Vec<JsValue> = {
                    let bytes = ta.buffer.lock();
                    (0..ta.length)
                        .map(|i| ta.kind.read_element(&bytes, ta.byte_offset, i))
                        .collect()
                };
                let mut out = Vec::with_capacity(snapshot.len());
                let self_val = JsValue::Native(NativeHandle::TypedArray(Arc::clone(ta)));
                for (i, v) in snapshot.into_iter().enumerate() {
                    self.host.check_budget(1)?;
                    out.push(
                        self.call_value(
                            &cb,
                            JsValue::Undefined,
                            vec![v, JsValue::Number(i as f64), self_val.clone()],
                            depth + 1,
                            Callee::Callback(&cb),
                        )
                        .await?,
                    );
                }
                self.typed_array_from_values(ta.kind, &out)
            }
            "filter" => {
                let cb = callback(args.first())?.clone();
                self.charge_scan_count(ta.length)?;
                self.host
                    .memory
                    .ensure_room(ta.length.saturating_mul(size_of::<JsValue>()))?;
                let snapshot: Vec<JsValue> = {
                    let bytes = ta.buffer.lock();
                    (0..ta.length)
                        .map(|i| ta.kind.read_element(&bytes, ta.byte_offset, i))
                        .collect()
                };
                let mut out = Vec::new();
                let self_val = JsValue::Native(NativeHandle::TypedArray(Arc::clone(ta)));
                for (i, v) in snapshot.into_iter().enumerate() {
                    self.host.check_budget(1)?;
                    if self
                        .call_value(
                            &cb,
                            JsValue::Undefined,
                            vec![v.clone(), JsValue::Number(i as f64), self_val.clone()],
                            depth + 1,
                            Callee::Callback(&cb),
                        )
                        .await?
                        .is_truthy()
                    {
                        out.push(v);
                    }
                }
                self.typed_array_from_values(ta.kind, &out)
            }
            "reduce" => {
                let cb = callback(args.first())?.clone();
                self.charge_scan_count(ta.length)?;
                self.host
                    .memory
                    .ensure_room(ta.length.saturating_mul(size_of::<JsValue>()))?;
                let snapshot: Vec<JsValue> = {
                    let bytes = ta.buffer.lock();
                    (0..ta.length)
                        .map(|i| ta.kind.read_element(&bytes, ta.byte_offset, i))
                        .collect()
                };
                let mut iter = snapshot.into_iter().enumerate();
                let mut acc = if args.len() >= 2 {
                    args[1].clone()
                } else {
                    match iter.next() {
                        Some((_, first)) => first,
                        None => {
                            return Err(SandboxError::RuntimeError(
                                "TypeError: Reduce of empty array with no initial value"
                                    .to_string(),
                            ));
                        }
                    }
                };
                let self_val = JsValue::Native(NativeHandle::TypedArray(Arc::clone(ta)));
                for (i, v) in iter {
                    self.host.check_budget(1)?;
                    acc = self
                        .call_value(
                            &cb,
                            JsValue::Undefined,
                            vec![acc, v, JsValue::Number(i as f64), self_val.clone()],
                            depth + 1,
                            Callee::Callback(&cb),
                        )
                        .await?;
                }
                Ok(acc)
            }
            "forEach" => {
                let cb = callback(args.first())?.clone();
                self.charge_scan_count(ta.length)?;
                self.host
                    .memory
                    .ensure_room(ta.length.saturating_mul(size_of::<JsValue>()))?;
                let snapshot: Vec<JsValue> = {
                    let bytes = ta.buffer.lock();
                    (0..ta.length)
                        .map(|i| ta.kind.read_element(&bytes, ta.byte_offset, i))
                        .collect()
                };
                let self_val = JsValue::Native(NativeHandle::TypedArray(Arc::clone(ta)));
                for (i, v) in snapshot.into_iter().enumerate() {
                    self.host.check_budget(1)?;
                    let _ = self
                        .call_value(
                            &cb,
                            JsValue::Undefined,
                            vec![v, JsValue::Number(i as f64), self_val.clone()],
                            depth + 1,
                            Callee::Callback(&cb),
                        )
                        .await?;
                }
                Ok(JsValue::Undefined)
            }
            "indexOf" | "includes" => {
                let needle = args.first().unwrap_or(&JsValue::Undefined);
                let bytes = ta.buffer.lock();
                let mut pending: u64 = 0;
                let mut found = None;
                for i in 0..ta.length {
                    pending += 1;
                    if pending >= 64 {
                        self.host.check_budget(pending)?;
                        pending = 0;
                    }
                    let elem = ta.kind.read_element(&bytes, ta.byte_offset, i);
                    let matched = if method == "includes" {
                        elem.same_value_zero(needle)
                    } else {
                        elem.strict_eq(needle)
                    };
                    if matched {
                        found = Some(i);
                        break;
                    }
                }
                if pending > 0 {
                    self.host.check_budget(pending)?;
                }
                if method == "includes" {
                    Ok(JsValue::Bool(found.is_some()))
                } else {
                    Ok(JsValue::Number(found.map_or(-1.0, |i| i as f64)))
                }
            }
            "join" | "toString" => {
                let sep = if method == "join" {
                    args.first()
                        .filter(|v| !matches!(v, JsValue::Undefined))
                        .map(JsValue::to_js_string)
                        .unwrap_or_else(|| ",".to_string())
                } else {
                    ",".to_string()
                };
                let bytes = ta.buffer.lock();
                let room = self.host.memory.room();
                let mut joined = String::new();
                for i in 0..ta.length {
                    if i > 0 {
                        push_within(&mut joined, &sep, room)?;
                    }
                    let element = ta.kind.read_element(&bytes, ta.byte_offset, i);
                    push_within(&mut joined, &element.to_js_string(), room)?;
                }
                Ok(JsValue::string(joined))
            }
            "at" => {
                let idx = args.first().map_or(0, |v| v.to_number().trunc() as isize);
                let len = ta.length as isize;
                let resolved = if idx < 0 { len + idx } else { idx };
                if resolved < 0 || resolved >= len {
                    Ok(JsValue::Undefined)
                } else {
                    let bytes = ta.buffer.lock();
                    Ok(ta
                        .kind
                        .read_element(&bytes, ta.byte_offset, resolved as usize))
                }
            }
            _ => Err(callee.not_a_function()),
        }
    }

    pub(super) fn call_data_view_method(
        &self,
        dv: &Arc<Counted<DataViewData>>,
        method: &str,
        args: &[JsValue],
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        let offset = args
            .first()
            .map_or(0, |v| v.to_number().max(0.0).trunc() as usize);
        let bounds_err = || {
            SandboxError::RuntimeError(
                "RangeError: Offset is outside the bounds of the DataView".to_string(),
            )
        };
        let mut guard = dv.buffer.lock();
        let bytes = guard.slice_mut();
        let abs = dv.byte_offset.saturating_add(offset);
        let end_limit = dv
            .byte_offset
            .saturating_add(dv.byte_length)
            .min(bytes.len());
        match method {
            "getInt8" => {
                if abs + 1 > end_limit {
                    return Err(bounds_err());
                }
                Ok(JsValue::Number(f64::from(bytes[abs] as i8)))
            }
            "getUint8" => {
                if abs + 1 > end_limit {
                    return Err(bounds_err());
                }
                Ok(JsValue::Number(f64::from(bytes[abs])))
            }
            "setInt8" | "setUint8" => {
                if abs + 1 > end_limit {
                    return Err(bounds_err());
                }
                let v = args.get(1).map_or(0.0, JsValue::to_number).trunc() as i32;
                bytes[abs] = v as u8;
                Ok(JsValue::Undefined)
            }
            "getInt16" | "getUint16" => {
                if abs + 2 > end_limit {
                    return Err(bounds_err());
                }
                let le = args.get(1).is_some_and(JsValue::is_truthy);
                let arr = [bytes[abs], bytes[abs + 1]];
                let val = if method == "getInt16" {
                    f64::from(if le {
                        i16::from_le_bytes(arr)
                    } else {
                        i16::from_be_bytes(arr)
                    })
                } else {
                    f64::from(if le {
                        u16::from_le_bytes(arr)
                    } else {
                        u16::from_be_bytes(arr)
                    })
                };
                Ok(JsValue::Number(val))
            }
            "setInt16" | "setUint16" => {
                if abs + 2 > end_limit {
                    return Err(bounds_err());
                }
                let v = args.get(1).map_or(0.0, JsValue::to_number).trunc() as i32;
                let le = args.get(2).is_some_and(JsValue::is_truthy);
                let raw = if le {
                    (v as u16).to_le_bytes()
                } else {
                    (v as u16).to_be_bytes()
                };
                bytes[abs..abs + 2].copy_from_slice(&raw);
                Ok(JsValue::Undefined)
            }
            "getInt32" | "getUint32" | "getFloat32" => {
                if abs + 4 > end_limit {
                    return Err(bounds_err());
                }
                let le = args.get(1).is_some_and(JsValue::is_truthy);
                let arr = [bytes[abs], bytes[abs + 1], bytes[abs + 2], bytes[abs + 3]];
                let val = match method {
                    "getInt32" => f64::from(if le {
                        i32::from_le_bytes(arr)
                    } else {
                        i32::from_be_bytes(arr)
                    }),
                    "getUint32" => f64::from(if le {
                        u32::from_le_bytes(arr)
                    } else {
                        u32::from_be_bytes(arr)
                    }),
                    _ => f64::from(if le {
                        f32::from_le_bytes(arr)
                    } else {
                        f32::from_be_bytes(arr)
                    }),
                };
                Ok(JsValue::Number(val))
            }
            "setInt32" | "setUint32" | "setFloat32" => {
                if abs + 4 > end_limit {
                    return Err(bounds_err());
                }
                let v = args.get(1).map_or(0.0, JsValue::to_number);
                let le = args.get(2).is_some_and(JsValue::is_truthy);
                let raw = match method {
                    "setFloat32" => {
                        if le {
                            (v as f32).to_le_bytes()
                        } else {
                            (v as f32).to_be_bytes()
                        }
                    }
                    _ => {
                        let i = v.trunc() as i64 as u32;
                        if le {
                            i.to_le_bytes()
                        } else {
                            i.to_be_bytes()
                        }
                    }
                };
                bytes[abs..abs + 4].copy_from_slice(&raw);
                Ok(JsValue::Undefined)
            }
            "getFloat64" => {
                if abs + 8 > end_limit {
                    return Err(bounds_err());
                }
                let le = args.get(1).is_some_and(JsValue::is_truthy);
                let mut arr = [0u8; 8];
                arr.copy_from_slice(&bytes[abs..abs + 8]);
                Ok(JsValue::Number(if le {
                    f64::from_le_bytes(arr)
                } else {
                    f64::from_be_bytes(arr)
                }))
            }
            "setFloat64" => {
                if abs + 8 > end_limit {
                    return Err(bounds_err());
                }
                let v = args.get(1).map_or(0.0, JsValue::to_number);
                let le = args.get(2).is_some_and(JsValue::is_truthy);
                let raw = if le { v.to_le_bytes() } else { v.to_be_bytes() };
                bytes[abs..abs + 8].copy_from_slice(&raw);
                Ok(JsValue::Undefined)
            }
            _ => Err(callee.not_a_function()),
        }
    }

    pub(super) fn call_buffer_ns_method(
        &self,
        method: &str,
        args: Vec<JsValue>,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        match method {
            "from" => {
                let first = args.first().unwrap_or(&JsValue::Undefined);
                let enc = args
                    .get(1)
                    .filter(|v| !matches!(v, JsValue::Undefined))
                    .map(|v| v.to_js_string().to_ascii_lowercase());
                let bytes: Vec<u8> = match first {
                    JsValue::String(s) => {
                        let estimated = match enc.as_deref() {
                            Some("hex") => s.len() / 2,
                            Some("base64" | "base64url") => (s.len() / 4).saturating_mul(3),
                            _ => s.len(),
                        };
                        self.host.memory.ensure_room(estimated)?;
                        match enc.as_deref() {
                            Some("hex") => hex::decode(s.as_str()).unwrap_or_default(),
                            Some("base64") => STANDARD.decode(s.as_str()).unwrap_or_default(),
                            Some("base64url") => {
                                URL_SAFE_NO_PAD.decode(s.as_str()).unwrap_or_default()
                            }
                            Some("latin1" | "binary") => s.chars().map(|c| c as u8).collect(),
                            _ => s.as_bytes().to_vec(),
                        }
                    }
                    JsValue::Bytes(b) => {
                        self.host.memory.ensure_room(b.len())?;
                        b.to_vec()
                    }
                    JsValue::Array(cell) => {
                        self.host.memory.ensure_room(cell.len())?;
                        cell.snapshot()
                            .iter()
                            .map(|v| v.to_number().trunc() as u8)
                            .collect()
                    }
                    JsValue::Native(NativeHandle::ArrayBuffer(buf)) => {
                        let guard = buf.lock();
                        self.host.memory.ensure_room(guard.len())?;
                        guard.to_vec()
                    }
                    JsValue::Native(NativeHandle::TypedArray(ta)) => {
                        let b = ta.buffer.lock();
                        let end =
                            (ta.byte_offset + ta.length * ta.kind.bytes_per_element()).min(b.len());
                        let slice = b.get(ta.byte_offset..end).unwrap_or_default();
                        self.host.memory.ensure_room(slice.len())?;
                        slice.to_vec()
                    }
                    _ => {
                        return Err(SandboxError::RuntimeError(
                            "TypeError: The first argument must be of type string or an instance of Buffer, ArrayBuffer, or Array"
                                .to_string(),
                        ));
                    }
                };
                self.host.memory.ensure_room(bytes.len())?;
                Ok(JsValue::bytes(bytes))
            }
            "alloc" | "allocUnsafe" => {
                let size = args.first().map_or(0.0, JsValue::to_number);
                if !size.is_finite() || size < 0.0 || size > 128.0 * 1024.0 * 1024.0 {
                    return Err(SandboxError::RuntimeError(
                        "RangeError: Invalid buffer size".to_string(),
                    ));
                }
                let len = size.trunc() as usize;
                self.host.memory.ensure_room(len)?;
                let fill = args.get(1).map_or(0u8, |v| v.to_number().trunc() as u8);
                Ok(JsValue::bytes(vec![fill; len]))
            }
            "concat" => {
                let Some(JsValue::Array(list)) = args.first() else {
                    return Ok(JsValue::bytes(Vec::new()));
                };
                let items = list.snapshot();
                let mut total_len = 0usize;
                for item in &items {
                    let added = match item {
                        JsValue::Bytes(b) => b.len(),
                        JsValue::Native(NativeHandle::TypedArray(ta)) => {
                            let b = ta.buffer.lock();
                            let end = (ta.byte_offset
                                + ta.length.saturating_mul(ta.kind.bytes_per_element()))
                            .min(b.len());
                            end.saturating_sub(ta.byte_offset)
                        }
                        _ => 0,
                    };
                    total_len = total_len.saturating_add(added);
                    self.host.memory.ensure_room(total_len)?;
                }
                let mut out = Vec::with_capacity(total_len);
                for item in items {
                    match item {
                        JsValue::Bytes(b) => out.extend_from_slice(&b),
                        JsValue::Native(NativeHandle::TypedArray(ta)) => {
                            let b = ta.buffer.lock();
                            let end = (ta.byte_offset
                                + ta.length.saturating_mul(ta.kind.bytes_per_element()))
                            .min(b.len());
                            out.extend_from_slice(b.get(ta.byte_offset..end).unwrap_or_default());
                        }
                        _ => {}
                    }
                }
                Ok(JsValue::bytes(out))
            }
            "isBuffer" => Ok(JsValue::Bool(matches!(
                args.first(),
                Some(JsValue::Bytes(_))
            ))),
            "byteLength" => {
                let len = match args.first() {
                    Some(JsValue::String(s)) => s.len(),
                    Some(JsValue::Bytes(b)) => b.len(),
                    Some(JsValue::Native(NativeHandle::ArrayBuffer(b))) => b.lock().len(),
                    _ => 0,
                };
                Ok(JsValue::Number(len as f64))
            }
            "decode" => {
                let raw: Vec<u8> = match args.first() {
                    Some(JsValue::Bytes(b)) => b.to_vec(),
                    Some(JsValue::Native(NativeHandle::TypedArray(ta))) => {
                        let b = ta.buffer.lock();
                        let end =
                            (ta.byte_offset + ta.length * ta.kind.bytes_per_element()).min(b.len());
                        b.get(ta.byte_offset..end).unwrap_or_default().to_vec()
                    }
                    Some(JsValue::Native(NativeHandle::ArrayBuffer(b))) => {
                        let guard = b.lock();
                        self.host.memory.ensure_room(guard.len())?;
                        guard.to_vec()
                    }
                    _ => Vec::new(),
                };
                let enc = args
                    .get(1)
                    .filter(|v| !matches!(v, JsValue::Undefined))
                    .map(|v| v.to_js_string().to_ascii_lowercase())
                    .unwrap_or_else(|| "utf-8".to_string());
                let text = match enc.as_str() {
                    "latin1" | "binary" | "iso-8859-1" => {
                        raw.iter().map(|&b| char::from(b)).collect()
                    }
                    "ascii" => raw.iter().map(|&b| char::from(b & 0x7f)).collect(),
                    _ => String::from_utf8_lossy(&raw).into_owned(),
                };
                self.host.memory.ensure_room(text.len())?;
                Ok(JsValue::string(text))
            }
            _ => Err(callee.not_a_function()),
        }
    }
}

/// Refuses what no `WeakMap` takes for a key.
fn check_weak_key(key: &JsValue) -> Result<(), SandboxError> {
    if key.is_object() || matches!(key, JsValue::Symbol(_)) {
        return Ok(());
    }
    Err(SandboxError::RuntimeError(
        "TypeError: Invalid value used as weak map key".to_string(),
    ))
}

/// Refuses what no `WeakSet` takes.
fn check_weak_value(value: &JsValue) -> Result<(), SandboxError> {
    if value.is_object() || matches!(value, JsValue::Symbol(_)) {
        return Ok(());
    }
    Err(SandboxError::RuntimeError(
        "TypeError: Invalid value used in weak set".to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_http_kit::SsrfPolicy;

    #[test]
    fn buffer_concat_and_from_check_memory_before_allocating() {
        let host = Arc::new(HostRuntime::new(
            5_000,
            1_000_000,
            4 * 1024 * 1024,
            SsrfPolicy::default(),
            None,
            None,
        ));
        let _scope = crate::js::heap::track_on_this_thread(Arc::clone(&host.memory));
        let evaluator = Evaluator::new(Arc::clone(&host));

        let buf_expr = Expr::Ident("Buffer".to_string());
        // 2 MiB buffer fits; concatenating 3 copies (6 MiB) must fail before allocating 6 MiB.
        let chunk = JsValue::bytes(vec![0xab; 2 * 1024 * 1024]);
        let list = JsValue::array(vec![chunk.clone(), chunk.clone(), chunk.clone()]);
        let err = evaluator.call_buffer_ns_method(
            "concat",
            vec![list],
            Callee::Method(&buf_expr, "concat"),
        );
        assert!(
            matches!(err, Err(SandboxError::MemoryLimitExceeded { .. })),
            "expected MemoryLimitExceeded, got {err:?}"
        );
        assert!(
            host.memory.peak_bytes() < 4 * 1024 * 1024,
            "peak bytes should stay below limit, got {}",
            host.memory.peak_bytes()
        );

        // `Buffer.from` when remaining room is smaller than source must fail before copying.
        let big_str = JsValue::string("x".repeat(1_500_000));
        let over_err = evaluator.call_buffer_ns_method(
            "from",
            vec![big_str],
            Callee::Method(&buf_expr, "from"),
        );
        assert!(
            matches!(over_err, Err(SandboxError::MemoryLimitExceeded { .. })),
            "expected MemoryLimitExceeded, got {over_err:?}"
        );
    }

    #[test]
    fn buffer_namespace_methods_cover_all_encodings_inputs_and_errors() {
        let host = Arc::new(HostRuntime::new(
            5_000,
            1_000_000,
            16 * 1024 * 1024,
            SsrfPolicy::default(),
            None,
            None,
        ));
        let _scope = crate::js::heap::track_on_this_thread(Arc::clone(&host.memory));
        let evaluator = Evaluator::new(Arc::clone(&host));
        let buf_expr = Expr::Ident("Buffer".to_string());
        let call = |method: &str, args: Vec<JsValue>| {
            evaluator.call_buffer_ns_method(method, args, Callee::Method(&buf_expr, method))
        };

        let expect_bytes = |method: &str, args: Vec<JsValue>, expected: &[u8]| {
            let val = call(method, args).ok();
            let got = match val {
                Some(JsValue::Bytes(b)) => Some(b.to_vec()),
                _ => None,
            };
            assert_eq!(got.as_deref(), Some(expected), "method={method}");
        };

        expect_bytes(
            "from",
            vec![JsValue::string("6869"), JsValue::string("hex")],
            b"hi",
        );
        expect_bytes(
            "from",
            vec![JsValue::string("aGk="), JsValue::string("base64")],
            b"hi",
        );
        expect_bytes(
            "from",
            vec![JsValue::string("aGk"), JsValue::string("base64url")],
            b"hi",
        );
        expect_bytes(
            "from",
            vec![JsValue::string("A\u{e9}"), JsValue::string("latin1")],
            &[0x41, 0xe9],
        );
        expect_bytes("from", vec![JsValue::bytes(vec![1, 2])], &[1, 2]);
        expect_bytes(
            "from",
            vec![JsValue::array(vec![
                JsValue::Number(65.0),
                JsValue::Number(66.0),
            ])],
            b"AB",
        );
        let ab = JsValue::Native(NativeHandle::ArrayBuffer(heap::new_array_buffer(vec![
            9, 8,
        ])));
        expect_bytes("from", vec![ab.clone()], &[9, 8]);
        let ta = JsValue::Native(NativeHandle::TypedArray(Counted::shared(TypedArrayData {
            kind: TypedArrayKind::Uint8,
            buffer: heap::new_array_buffer(vec![10, 20, 30]),
            byte_offset: 1,
            length: 2,
        })));
        expect_bytes("from", vec![ta.clone()], &[20, 30]);
        assert!(call("from", vec![JsValue::Number(1.0)]).is_err());

        expect_bytes(
            "alloc",
            vec![JsValue::Number(3.0), JsValue::Number(65.0)],
            b"AAA",
        );
        expect_bytes("allocUnsafe", vec![JsValue::Number(2.0)], &[0, 0]);
        assert!(call("alloc", vec![JsValue::Number(-1.0)]).is_err());

        expect_bytes(
            "concat",
            vec![JsValue::array(vec![
                JsValue::bytes(vec![1]),
                ta.clone(),
                JsValue::Number(9.0),
            ])],
            &[1, 20, 30],
        );
        expect_bytes("concat", vec![JsValue::Undefined], &[]);

        assert!(matches!(
            call("isBuffer", vec![JsValue::bytes(vec![1])]),
            Ok(JsValue::Bool(true))
        ));
        assert!(matches!(
            call("isBuffer", vec![JsValue::Number(1.0)]),
            Ok(JsValue::Bool(false))
        ));
        assert_eq!(
            call("byteLength", vec![JsValue::string("abc")])
                .ok()
                .map(|v| v.to_number()),
            Some(3.0)
        );
        assert_eq!(
            call("byteLength", vec![JsValue::bytes(vec![1, 2])])
                .ok()
                .map(|v| v.to_number()),
            Some(2.0)
        );
        assert_eq!(
            call("byteLength", vec![ab.clone()])
                .ok()
                .map(|v| v.to_number()),
            Some(2.0)
        );
        assert_eq!(
            call("byteLength", vec![JsValue::Undefined])
                .ok()
                .map(|v| v.to_number()),
            Some(0.0)
        );

        assert_eq!(
            call("decode", vec![JsValue::bytes(b"hi".to_vec())])
                .ok()
                .map(|v| v.to_js_string()),
            Some("hi".to_string())
        );
        assert_eq!(
            call("decode", vec![ta, JsValue::string("latin1")])
                .ok()
                .map(|v| v.to_js_string()),
            Some("\u{14}\u{1e}".to_string())
        );
        assert_eq!(
            call("decode", vec![ab, JsValue::string("ascii")])
                .ok()
                .map(|v| v.to_js_string()),
            Some("\t\u{8}".to_string())
        );
        assert_eq!(
            call("decode", vec![JsValue::Undefined])
                .ok()
                .map(|v| v.to_js_string()),
            Some(String::new())
        );
        assert!(call("noSuchMethod", vec![]).is_err());
    }

    #[tokio::test]
    async fn array_buffer_typed_array_and_slice_enforce_memory_ceiling_and_release_on_drop() {
        let mk_host = |limit: usize| {
            Arc::new(HostRuntime::new(
                5_000,
                10_000_000,
                limit,
                SsrfPolicy::default(),
                None,
                None,
            ))
        };

        // 1. Repeated `new ArrayBuffer(...)` must accumulate in MemoryTracker and fail at ceiling.
        let host = mk_host(4 * 1024 * 1024);
        let err = crate::js::execute_js(
            "const a = []; for (let i = 0; i < 10; i++) a.push(new ArrayBuffer(2 * 1024 * 1024)); return a.length;",
            &js_json::JsValue::Null,
            Arc::clone(&host),
        )
        .await;
        assert!(
            matches!(err, Err(SandboxError::MemoryLimitExceeded { .. })),
            "expected MemoryLimitExceeded for repeated ArrayBuffer allocations, got {err:?}"
        );
        assert!(
            host.memory.peak_bytes() >= 2 * 1024 * 1024,
            "first 2 MiB ArrayBuffer must have been recorded in MemoryTracker, peak={}",
            host.memory.peak_bytes()
        );
        assert_eq!(
            host.memory.current_bytes(),
            0,
            "all ArrayBuffer memory must be released after execution teardown"
        );

        // 2. Repeated `new Uint8Array(...)` & `new Float64Array(...)` must fail at ceiling.
        let host2 = mk_host(4 * 1024 * 1024);
        let err2 = crate::js::execute_js(
            "const a = []; for (let i = 0; i < 10; i++) a.push(new Float64Array(256 * 1024)); return a.length;",
            &js_json::JsValue::Null,
            Arc::clone(&host2),
        )
        .await;
        assert!(
            matches!(err2, Err(SandboxError::MemoryLimitExceeded { .. })),
            "expected MemoryLimitExceeded for repeated TypedArray allocations, got {err2:?}"
        );
        assert_eq!(host2.memory.current_bytes(), 0);

        // 3. `ArrayBuffer.prototype.slice` must track and enforce memory ceiling.
        let host3 = mk_host(4 * 1024 * 1024);
        let err3 = crate::js::execute_js(
            "const base = new ArrayBuffer(2 * 1024 * 1024); const a = [base]; for (let i = 0; i < 5; i++) a.push(base.slice(0)); return a.length;",
            &js_json::JsValue::Null,
            Arc::clone(&host3),
        )
        .await;
        assert!(
            matches!(err3, Err(SandboxError::MemoryLimitExceeded { .. })),
            "expected MemoryLimitExceeded for ArrayBuffer.slice, got {err3:?}"
        );
        assert_eq!(host3.memory.current_bytes(), 0);
    }

    #[tokio::test]
    async fn map_and_set_track_memory_and_break_cycles() {
        // 1. Cyclic Map & Set holding ArrayBuffers must release all memory on teardown.
        let host_cycle = Arc::new(HostRuntime::new(
            5_000,
            1_000_000,
            8 * 1024 * 1024,
            SsrfPolicy::default(),
            None,
            None,
        ));
        let res = crate::js::execute_js(
            "const m = new Map(); m.set('self', m); m.set('buf', new ArrayBuffer(1024 * 1024));\n\
             const s = new Set(); s.add(s); s.add(m); s.add(new Uint8Array(1024 * 1024));\n\
             const wm = new WeakMap(); wm.set(wm, wm); wm.set(m, s);\n\
             return m.size + s.size;",
            &js_json::JsValue::Null,
            Arc::clone(&host_cycle),
        )
        .await;
        assert_eq!(res.ok().flatten(), Some(js_json::JsValue::Number(5.0)));
        assert!(
            host_cycle.memory.peak_bytes() >= 2 * 1024 * 1024,
            "buffers inside Map/Set must be recorded in peak_bytes, got {}",
            host_cycle.memory.peak_bytes()
        );
        assert_eq!(
            host_cycle.memory.current_bytes(),
            0,
            "cyclic Map/Set/WeakMap graphs must be broken and release all tracked bytes"
        );

        // 2. Map & Set growth must enforce MemoryTracker ceiling.
        let host_mem = Arc::new(HostRuntime::new(
            5_000,
            10_000_000,
            128 * 1024,
            SsrfPolicy::default(),
            None,
            None,
        ));
        let err_map = crate::js::execute_js(
            "const m = new Map(); for (let i = 0; i < 5000; i++) m.set(i, i); return m.size;",
            &js_json::JsValue::Null,
            Arc::clone(&host_mem),
        )
        .await;
        assert!(
            matches!(err_map, Err(SandboxError::MemoryLimitExceeded { .. })),
            "expected MemoryLimitExceeded when Map grows past 128 KiB, got {err_map:?}"
        );
        assert_eq!(host_mem.memory.current_bytes(), 0);

        let host_set_mem = Arc::new(HostRuntime::new(
            5_000,
            10_000_000,
            128 * 1024,
            SsrfPolicy::default(),
            None,
            None,
        ));
        let err_set = crate::js::execute_js(
            "const s = new Set(); for (let i = 0; i < 10000; i++) s.add(i); return s.size;",
            &js_json::JsValue::Null,
            Arc::clone(&host_set_mem),
        )
        .await;
        assert!(
            matches!(err_set, Err(SandboxError::MemoryLimitExceeded { .. })),
            "expected MemoryLimitExceeded when Set grows past 128 KiB, got {err_set:?}"
        );
        assert_eq!(host_set_mem.memory.current_bytes(), 0);
    }
}
