//! Swift symbol demangler core AST builder and operator/type parsers.

use super::*;

/// `Demangler.cpp`, the subset app code produces.
pub(super) struct Demangler<'a> {
    pub(super) text: &'a [u8],
    pub(super) pos: usize,
    pub(super) nodes: Vec<Node>,
    pub(super) node_stack: Vec<Id>,
    pub(super) substitutions: Vec<Id>,
    pub(super) words: Vec<String>,
}

pub(super) type R = Res<Option<Id>>;

impl<'a> Demangler<'a> {
    pub(super) fn new(text: &'a str) -> Self {
        Self {
            text: text.as_bytes(),
            pos: 0,
            nodes: Vec::new(),
            node_stack: Vec::new(),
            substitutions: Vec::new(),
            words: Vec::new(),
        }
    }

    // The arena.

    pub(super) fn kind(&self, id: Id) -> Option<Kind> {
        self.nodes.get(id).map(|node| node.kind)
    }

    pub(super) fn children_len(&self, id: Id) -> usize {
        self.nodes.get(id).map_or(0, |node| node.children.len())
    }

    pub(super) fn child_at(&self, id: Id, index: usize) -> Option<Id> {
        self.nodes
            .get(id)
            .and_then(|node| node.children.get(index).copied())
    }

    pub(super) fn kind_of_child(&self, id: Id, index: usize) -> Option<Kind> {
        self.child_at(id, index).and_then(|child| self.kind(child))
    }

    pub(super) fn text_of(&self, id: Id) -> Option<&str> {
        self.nodes.get(id).and_then(|node| node.text.as_deref())
    }

    pub(super) fn push_child(&mut self, parent: Id, child: Id) {
        if let Some(node) = self.nodes.get_mut(parent) {
            node.children.push(child);
        }
    }

    /// `Demangler::demangleSymbol`, for a name whose prefix is already known.
    pub(super) fn demangle_symbol(&mut self, prefix_length: usize) -> Res<Id> {
        self.pos = prefix_length;

        while self.pos < self.text.len() {
            let Some(node) = self.demangle_operator()? else {
                return Err(NotReadable);
            };
            self.push_node(node)?;
        }

        let top_level = self.create_node(Kind::Global)?;

        // An unmangled suffix (".resume.0", ".cold.1") is not printed.
        self.pop_node_kind(Kind::Suffix);

        let mut parent = top_level;

        while let Some(attribute) = self.pop_node_if(is_function_attr_kind) {
            self.push_child(parent, attribute);
            if matches!(
                self.kind(attribute),
                Some(Kind::PartialApplyForwarder | Kind::PartialApplyObjCForwarder)
            ) {
                parent = attribute;
            }
        }

        // The real demangler adds every node left on the stack, and prints them one after
        // another. One code entity is a name; anything else is not.
        if self.node_stack.len() != 1 {
            return Err(NotReadable);
        }
        let entity = self.node_stack[0];
        if !self.is_code_symbol(entity) {
            return Err(NotReadable);
        }
        self.push_child(parent, entity);
        Ok(top_level)
    }

    // Reading the text.

    pub(super) fn peek_char(&self) -> u8 {
        self.text.get(self.pos).copied().unwrap_or(END)
    }

    pub(super) fn next_char(&mut self) -> u8 {
        match self.text.get(self.pos) {
            Some(c) => {
                self.pos += 1;
                *c
            }
            None => END,
        }
    }

    pub(super) fn next_if(&mut self, s: &str) -> bool {
        let wanted = s.as_bytes();
        if self
            .text
            .get(self.pos..)
            .is_some_and(|rest| rest.starts_with(wanted))
        {
            self.pos += wanted.len();
            true
        } else {
            false
        }
    }

    /// `Demangler::pushBack`. After a read past the end it would step back onto the last
    /// character and read it again, which is not a mangling.
    pub(super) fn push_back(&mut self, c: u8) -> Res<()> {
        if c == END || self.pos == 0 {
            return Err(NotReadable);
        }
        self.pos -= 1;
        Ok(())
    }

    // Nodes.

    pub(super) fn create_full(
        &mut self,
        kind: Kind,
        text: Option<String>,
        index: Option<i64>,
    ) -> Res<Id> {
        if self.nodes.len() >= MAX_NODES {
            return Err(NotReadable);
        }
        self.nodes.push(Node {
            kind,
            text,
            index,
            children: Vec::new(),
        });
        Ok(self.nodes.len() - 1)
    }

    pub(super) fn create_node(&mut self, kind: Kind) -> Res<Id> {
        self.create_full(kind, None, None)
    }

    pub(super) fn create_text_node(&mut self, kind: Kind, text: &str) -> Res<Id> {
        self.create_full(kind, Some(text.to_string()), None)
    }

    pub(super) fn create_index_node(&mut self, kind: Kind, index: i64) -> Res<Id> {
        self.create_full(kind, None, Some(index))
    }

    pub(super) fn create_with_child(&mut self, kind: Kind, child: Option<Id>) -> R {
        let Some(child) = child else {
            return Ok(None);
        };
        let node = self.create_node(kind)?;
        self.push_child(node, child);
        Ok(Some(node))
    }

    pub(super) fn create_with_children(&mut self, kind: Kind, children: &[Option<Id>]) -> R {
        if children.iter().any(Option::is_none) {
            return Ok(None);
        }
        let node = self.create_node(kind)?;
        for child in children.iter().flatten() {
            self.push_child(node, *child);
        }
        Ok(Some(node))
    }

    pub(super) fn create_type(&mut self, child: Option<Id>) -> R {
        self.create_with_child(Kind::Type, child)
    }

    pub(super) fn add_child(&mut self, parent: Option<Id>, child: Option<Id>) -> Option<Id> {
        let (parent, child) = (parent?, child?);
        self.push_child(parent, child);
        Some(parent)
    }

    pub(super) fn change_kind(&mut self, node: Option<Id>, kind: Kind) -> R {
        let Some(node) = node else {
            return Ok(None);
        };
        let (text, index, children) = match self.nodes.get(node) {
            Some(found) => (found.text.clone(), found.index, found.children.clone()),
            None => return Ok(None),
        };
        let changed = self.create_full(kind, text, index)?;
        if let Some(changed_node) = self.nodes.get_mut(changed) {
            changed_node.children = children;
        }
        Ok(Some(changed))
    }

    pub(super) fn reverse_children(&mut self, node: Id, starting_at: usize) {
        if let Some(found) = self.nodes.get_mut(node) {
            if starting_at < found.children.len() {
                found.children[starting_at..].reverse();
            }
        }
    }

    // The node stack.

    pub(super) fn push_node(&mut self, node: Id) -> Res<()> {
        if self.node_stack.len() >= MAX_STACK {
            return Err(NotReadable);
        }
        self.node_stack.push(node);
        Ok(())
    }

    pub(super) fn pop_node(&mut self) -> Option<Id> {
        self.node_stack.pop()
    }

    pub(super) fn pop_node_kind(&mut self, kind: Kind) -> Option<Id> {
        let top = *self.node_stack.last()?;
        if self.kind(top) != Some(kind) {
            return None;
        }
        self.pop_node()
    }

    pub(super) fn pop_node_if(&mut self, predicate: fn(Kind) -> bool) -> Option<Id> {
        let top = *self.node_stack.last()?;
        if !self.kind(top).is_some_and(predicate) {
            return None;
        }
        self.pop_node()
    }

    pub(super) fn add_substitution(&mut self, node: Option<Id>) {
        if let Some(node) = node {
            self.substitutions.push(node);
        }
    }

    // Numbers.

    pub(super) fn demangle_natural(&mut self) -> i64 {
        if !is_digit(self.peek_char()) {
            return NOTHING;
        }
        let mut num: i64 = 0;
        loop {
            let c = self.peek_char();
            if !is_digit(c) {
                return num;
            }
            num = 10 * num + i64::from(c - b'0');
            if num > INT_MAX {
                return NOTHING;
            }
            self.next_char();
        }
    }

    pub(super) fn demangle_index(&mut self) -> i64 {
        if self.next_if("_") {
            return 0;
        }
        let num = self.demangle_natural();
        if (0..INT_MAX).contains(&num) && self.next_if("_") {
            return num + 1;
        }
        NOTHING
    }

    pub(super) fn demangle_index_as_node(&mut self) -> R {
        let index = self.demangle_index();
        if index >= 0 {
            return Ok(Some(self.create_index_node(Kind::Number, index)?));
        }
        Ok(None)
    }

    /// `Demangler::demangleOperator`.
    pub(super) fn demangle_operator(&mut self) -> R {
        let c = self.next_char();
        match c {
            b'A' => self.demangle_multi_substitutions(),
            b'B' => self.demangle_builtin_type(),
            b'C' => self.demangle_any_generic_type(Kind::Class),
            b'E' => self.demangle_extension_context(),
            b'F' => self.demangle_plain_function(),
            b'G' => self.demangle_bound_generic_type(),
            b'K' => Ok(Some(self.create_node(Kind::ThrowsAnnotation)?)),
            b'L' => self.demangle_local_identifier(),
            b'M' => self.demangle_metatype(),
            b'O' => self.demangle_any_generic_type(Kind::Enum),
            b'P' => self.demangle_any_generic_type(Kind::Protocol),
            b'Q' => self.demangle_archetype(),
            b'R' => self.demangle_generic_requirement(),
            b'S' => self.demangle_standard_substitution(),
            b'T' => self.demangle_thunk_or_specialization(),
            b'V' => self.demangle_any_generic_type(Kind::Structure),
            b'W' => self.demangle_witness(),
            b'X' => self.demangle_special_type(),
            b'Y' => self.demangle_type_annotation(),
            b'Z' => {
                let entity = self.pop_node_if(is_entity);
                self.create_with_child(Kind::Static, entity)
            }
            b'a' => self.demangle_any_generic_type(Kind::TypeAlias),
            b'c' => self.pop_function_type(Kind::FunctionType),
            b'd' => Ok(Some(self.create_node(Kind::VariadicMarker)?)),
            b'f' => self.demangle_function_entity(),
            b'h' => {
                let child = self.pop_type_and_get_child();
                let shared = self.create_with_child(Kind::Shared, child)?;
                self.create_type(shared)
            }
            b'i' => self.demangle_subscript(),
            b'l' => self.demangle_generic_signature(false),
            b'm' => {
                let type_node = self.pop_node_kind(Kind::Type);
                let metatype = self.create_with_child(Kind::Metatype, type_node)?;
                self.create_type(metatype)
            }
            b'n' => {
                let child = self.pop_type_and_get_child();
                let owned = self.create_with_child(Kind::Owned, child)?;
                self.create_type(owned)
            }
            b'o' => self.demangle_operator_identifier(),
            b'p' => {
                let list = self.demangle_protocol_list()?;
                self.create_type(list)
            }
            b'q' => {
                let param = self.demangle_generic_param_index()?;
                self.create_type(param)
            }
            b'r' => self.demangle_generic_signature(true),
            b's' => Ok(Some(self.create_text_node(Kind::Module, STDLIB_NAME)?)),
            b't' => self.pop_tuple(),
            b'u' => self.demangle_generic_type(),
            b'v' => {
                let entity = self.demangle_entity(Kind::Variable)?;
                self.demangle_accessor(entity)
            }
            b'w' => self.demangle_value_witness(),
            b'x' => {
                let param = self.get_dependent_generic_param_type(0, 0)?;
                self.create_type(param)
            }
            b'y' => Ok(Some(self.create_node(Kind::EmptyList)?)),
            b'z' => {
                let child = self.pop_type_and_get_child();
                let in_out = self.create_with_child(Kind::InOut, child)?;
                self.create_type(in_out)
            }
            b'_' => Ok(Some(self.create_node(Kind::FirstElementMarker)?)),
            b'.' => {
                self.push_back(c)?;
                Ok(Some(self.create_suffix()?))
            }
            _ => {
                if !is_digit(c) {
                    // D, H, I, N, g, $ and the symbolic references: not read here.
                    return Err(NotReadable);
                }
                self.push_back(c)?;
                self.demangle_identifier()
            }
        }
    }

    pub(super) fn create_suffix(&mut self) -> Res<Id> {
        let suffix =
            String::from_utf8_lossy(self.text.get(self.pos..).unwrap_or_default()).into_owned();
        self.pos = self.text.len();
        self.create_full(Kind::Suffix, Some(suffix), None)
    }

    // Substitutions.

    pub(super) fn demangle_multi_substitutions(&mut self) -> R {
        let mut repeat_count: i64 = -1;
        loop {
            let c = self.next_char();
            if c == END {
                return Ok(None);
            }
            if is_lower_letter(c) {
                let Some(node) =
                    self.push_multi_substitutions(repeat_count, usize::from(c - b'a'))?
                else {
                    return Ok(None);
                };
                self.push_node(node)?;
                repeat_count = -1;
                continue;
            }
            if is_upper_letter(c) {
                return self.push_multi_substitutions(repeat_count, usize::from(c - b'A'));
            }
            if c == b'_' {
                let index = repeat_count + 27;
                return Ok(usize::try_from(index)
                    .ok()
                    .and_then(|index| self.substitutions.get(index).copied()));
            }
            self.push_back(c)?;
            repeat_count = self.demangle_natural();
            if repeat_count < 0 {
                return Ok(None);
            }
        }
    }

    pub(super) fn push_multi_substitutions(
        &mut self,
        repeat_count: i64,
        substitution_index: usize,
    ) -> R {
        let Some(node) = self.substitutions.get(substitution_index).copied() else {
            return Ok(None);
        };
        if repeat_count > MAX_REPEAT_COUNT {
            return Ok(None);
        }
        let mut count = repeat_count;
        while count > 1 {
            count -= 1;
            self.push_node(node)?;
        }
        Ok(Some(node))
    }

    pub(super) fn create_swift_type(&mut self, kind: Kind, name: &str) -> R {
        let module = self.create_text_node(Kind::Module, STDLIB_NAME)?;
        let identifier = self.create_text_node(Kind::Identifier, name)?;
        let nominal = self.create_with_children(kind, &[Some(module), Some(identifier)])?;
        self.create_type(nominal)
    }

    pub(super) fn demangle_standard_substitution(&mut self) -> R {
        let c = self.next_char();
        match c {
            b'o' => Ok(Some(
                self.create_text_node(Kind::Module, MANGLING_MODULE_OBJC)?,
            )),
            b'C' => Ok(Some(
                self.create_text_node(Kind::Module, MANGLING_MODULE_CLANG_IMPORTER)?,
            )),
            b'g' => {
                let optional = self.create_swift_type(Kind::Enum, "Optional")?;
                let wrapped = self.pop_node_kind(Kind::Type);
                let type_list = self.create_with_child(Kind::TypeList, wrapped)?;
                let bound =
                    self.create_with_children(Kind::BoundGenericEnum, &[optional, type_list])?;
                let optional_type = self.create_type(bound)?;
                self.add_substitution(optional_type);
                Ok(optional_type)
            }
            _ => {
                self.push_back(c)?;
                let mut repeat_count = self.demangle_natural();
                if repeat_count > MAX_REPEAT_COUNT {
                    return Ok(None);
                }
                let second_level = self.next_if("c");
                let letter = self.next_char();
                let Some(node) = self.create_standard_substitution(letter, second_level)? else {
                    return Ok(None);
                };
                while repeat_count > 1 {
                    repeat_count -= 1;
                    self.push_node(node)?;
                }
                Ok(Some(node))
            }
        }
    }

    pub(super) fn create_standard_substitution(&mut self, c: u8, second_level: bool) -> R {
        let entry = if second_level {
            concurrency_type(c)
        } else {
            standard_type(c)
        };
        let Some((kind, name)) = entry else {
            return Ok(None);
        };
        self.create_swift_type(kind, name)
    }

    // Identifiers.

    pub(super) fn demangle_identifier(&mut self) -> R {
        let mut has_word_substitutions = false;
        let first = self.peek_char();
        if !is_digit(first) {
            return Ok(None);
        }
        if first == b'0' {
            self.next_char();
            if self.peek_char() == b'0' {
                // Punycode: not read here.
                return Err(NotReadable);
            }
            has_word_substitutions = true;
        }

        let mut identifier = String::new();
        loop {
            while has_word_substitutions && is_letter(self.peek_char()) {
                let c = self.next_char();
                let word_index = if is_lower_letter(c) {
                    usize::from(c - b'a')
                } else {
                    has_word_substitutions = false;
                    usize::from(c - b'A')
                };
                let Some(word) = self.words.get(word_index) else {
                    return Ok(None);
                };
                identifier.push_str(word);
                if identifier.len() > MAX_IDENTIFIER_LENGTH {
                    return Err(NotReadable);
                }
            }

            if self.next_if("0") {
                break;
            }

            let num_chars = self.demangle_natural();
            if num_chars <= 0 {
                return Ok(None);
            }
            let Ok(num_chars) = usize::try_from(num_chars) else {
                return Ok(None);
            };
            if self.pos + num_chars > self.text.len() {
                return Ok(None);
            }
            let slice: Vec<u8> = self.text[self.pos..self.pos + num_chars].to_vec();
            identifier.push_str(&String::from_utf8_lossy(&slice));
            if identifier.len() > MAX_IDENTIFIER_LENGTH {
                return Err(NotReadable);
            }

            // The words a later identifier may refer to, as the mangler found them.
            let mut word_start: Option<usize> = None;
            for index in 0..=slice.len() {
                let c = slice.get(index).copied().unwrap_or(END);
                if let Some(start) = word_start {
                    let previous = index
                        .checked_sub(1)
                        .and_then(|before| slice.get(before).copied())
                        .unwrap_or(END);
                    if is_word_end(c, previous) {
                        if index - start >= 2 && self.words.len() < MAX_NUM_WORDS {
                            self.words
                                .push(String::from_utf8_lossy(&slice[start..index]).into_owned());
                        }
                        word_start = None;
                    }
                }
                if word_start.is_none() && is_word_start(c) {
                    word_start = Some(index);
                }
            }

            self.pos += num_chars;
            if !has_word_substitutions {
                break;
            }
        }

        if identifier.is_empty() {
            return Ok(None);
        }
        let node = self.create_full(Kind::Identifier, Some(identifier), None)?;
        self.add_substitution(Some(node));
        Ok(Some(node))
    }

    pub(super) fn demangle_operator_identifier(&mut self) -> R {
        let Some(identifier) = self.pop_node_kind(Kind::Identifier) else {
            return Ok(None);
        };
        const TABLE: &[u8] = b"& @/= >    <*!|+?%-~   ^ .";
        let mut operator_text = String::new();
        for c in self.text_of(identifier).unwrap_or_default().bytes() {
            if !is_lower_letter(c) {
                return Ok(None);
            }
            let op = TABLE.get(usize::from(c - b'a')).copied().unwrap_or(b' ');
            if op == b' ' {
                return Ok(None);
            }
            operator_text.push(char::from(op));
        }
        let kind = match self.next_char() {
            b'i' => Kind::InfixOperator,
            b'p' => Kind::PrefixOperator,
            b'P' => Kind::PostfixOperator,
            _ => return Ok(None),
        };
        Ok(Some(self.create_full(kind, Some(operator_text), None)?))
    }

    pub(super) fn demangle_local_identifier(&mut self) -> R {
        if self.next_if("L") {
            let discriminator = self.pop_node_kind(Kind::Identifier);
            let name = self.pop_node_if(is_decl_name_kind);
            return self.create_with_children(Kind::PrivateDeclName, &[discriminator, name]);
        }
        if self.next_if("l") {
            let discriminator = self.pop_node_kind(Kind::Identifier);
            return self.create_with_child(Kind::PrivateDeclName, discriminator);
        }
        let c = self.peek_char();
        if (b'a'..=b'j').contains(&c) || (b'A'..=b'J').contains(&c) {
            // A related entity of an imported declaration: not read here.
            return Err(NotReadable);
        }
        let discriminator = self.demangle_index_as_node()?;
        let name = self.pop_node_if(is_decl_name_kind);
        self.create_with_children(Kind::LocalDeclName, &[discriminator, name])
    }

    // Contexts.

    pub(super) fn pop_module(&mut self) -> R {
        if let Some(identifier) = self.pop_node_kind(Kind::Identifier) {
            return self.change_kind(Some(identifier), Kind::Module);
        }
        Ok(self.pop_node_kind(Kind::Module))
    }

    pub(super) fn pop_context(&mut self) -> R {
        if let Some(module) = self.pop_module()? {
            return Ok(Some(module));
        }
        if let Some(type_node) = self.pop_node_kind(Kind::Type) {
            if self.children_len(type_node) != 1 {
                return Ok(None);
            }
            let Some(child) = self.child_at(type_node, 0) else {
                return Ok(None);
            };
            if !self.kind(child).is_some_and(is_context_kind) {
                return Ok(None);
            }
            return Ok(Some(child));
        }
        Ok(self.pop_node_if(is_context_kind))
    }

    pub(super) fn pop_type_and_get_child(&mut self) -> Option<Id> {
        let type_node = self.pop_node_kind(Kind::Type)?;
        if self.children_len(type_node) != 1 {
            return None;
        }
        self.child_at(type_node, 0)
    }

    pub(super) fn pop_type_and_get_any_generic(&mut self) -> Option<Id> {
        let child = self.pop_type_and_get_child()?;
        if self.kind(child).is_some_and(is_any_generic_kind) {
            return Some(child);
        }
        None
    }

    // Types.

    pub(super) fn demangle_builtin_type(&mut self) -> R {
        const MAX_TYPE_SIZE: i64 = 4096;
        let c = self.next_char();
        if let Some(named) = builtin_type_name(c) {
            let name = self.create_text_node(Kind::BuiltinTypeName, named)?;
            return self.create_type(Some(name));
        }
        let type_node = match c {
            b'f' => {
                let size = self.demangle_index() - 1;
                if size <= 0 || size > MAX_TYPE_SIZE {
                    return Ok(None);
                }
                self.create_full(
                    Kind::BuiltinTypeName,
                    Some(format!("Builtin.FPIEEE{size}")),
                    None,
                )?
            }
            b'i' => {
                let size = self.demangle_index() - 1;
                if size <= 0 || size > MAX_TYPE_SIZE {
                    return Ok(None);
                }
                self.create_full(
                    Kind::BuiltinTypeName,
                    Some(format!("Builtin.Int{size}")),
                    None,
                )?
            }
            b'v' => {
                let elements = self.demangle_index() - 1;
                if elements <= 0 || elements > MAX_TYPE_SIZE {
                    return Ok(None);
                }
                let Some(element_type) = self.pop_type_and_get_child() else {
                    return Ok(None);
                };
                let element_text = self.text_of(element_type).unwrap_or_default().to_string();
                if self.kind(element_type) != Some(Kind::BuiltinTypeName)
                    || !element_text.starts_with("Builtin.")
                {
                    return Ok(None);
                }
                let element_name = element_text.get(8..).unwrap_or_default().to_string();
                self.create_full(
                    Kind::BuiltinTypeName,
                    Some(format!("Builtin.Vec{elements}x{element_name}")),
                    None,
                )?
            }
            // Fixed arrays, borrows and the tuple type: not read here.
            _ => return Err(NotReadable),
        };
        self.create_type(Some(type_node))
    }

    pub(super) fn demangle_any_generic_type(&mut self, kind: Kind) -> R {
        let name = self.pop_node_if(is_decl_name_kind);
        let context = self.pop_context()?;
        let nominal = self.create_with_children(kind, &[context, name])?;
        let type_node = self.create_type(nominal)?;
        self.add_substitution(type_node);
        Ok(type_node)
    }

    pub(super) fn demangle_extension_context(&mut self) -> R {
        let generic_signature = self.pop_node_kind(Kind::DependentGenericSignature);
        let module = self.pop_module()?;
        let type_node = self.pop_type_and_get_any_generic();
        let mut extension = self.create_with_children(Kind::Extension, &[module, type_node])?;
        if generic_signature.is_some() {
            extension = self.add_child(extension, generic_signature);
        }
        Ok(extension)
    }

    /// The opaque return type nodes a declaration's type holds are, in the real demangler,
    /// given the declaration's mangled name; it is never printed, so it is left out here.
    pub(super) fn demangle_plain_function(&mut self) -> R {
        let generic_signature = self.pop_node_kind(Kind::DependentGenericSignature);
        let mut type_node = self.pop_function_type(Kind::FunctionType)?;
        let label_list = self.pop_function_param_labels(type_node)?;
        if generic_signature.is_some() {
            let dependent = self.create_with_children(
                Kind::DependentGenericType,
                &[generic_signature, type_node],
            )?;
            type_node = self.create_type(dependent)?;
        }
        let name = self.pop_node_if(is_decl_name_kind);
        let context = self.pop_context()?;
        match label_list {
            Some(_) => {
                self.create_with_children(Kind::Function, &[context, name, label_list, type_node])
            }
            None => self.create_with_children(Kind::Function, &[context, name, type_node]),
        }
    }

    pub(super) fn pop_function_type(&mut self, kind: Kind) -> R {
        let function_type = self.create_node(kind)?;
        let mut function_type = Some(function_type);

        let sending = self.pop_node_kind(Kind::SendingResultFunctionType);
        self.add_child(function_type, sending);
        let isolation = self.pop_node_if(|kind| {
            matches!(
                kind,
                Kind::GlobalActorFunctionType
                    | Kind::IsolatedAnyFunctionType
                    | Kind::NonIsolatedCallerFunctionType
            )
        });
        self.add_child(function_type, isolation);
        let throws = self.pop_node_if(|kind| {
            matches!(kind, Kind::ThrowsAnnotation | Kind::TypedThrowsAnnotation)
        });
        self.add_child(function_type, throws);
        let concurrent = self.pop_node_kind(Kind::ConcurrentFunctionType);
        self.add_child(function_type, concurrent);
        let async_annotation = self.pop_node_kind(Kind::AsyncAnnotation);
        self.add_child(function_type, async_annotation);

        let arguments = self.pop_function_params(Kind::ArgumentTuple)?;
        function_type = self.add_child(function_type, arguments);
        let result = self.pop_function_params(Kind::ReturnType)?;
        function_type = self.add_child(function_type, result);

        self.create_type(function_type)
    }

    pub(super) fn pop_function_params(&mut self, kind: Kind) -> R {
        let params_type = if self.pop_node_kind(Kind::EmptyList).is_some() {
            let tuple = self.create_node(Kind::Tuple)?;
            self.create_type(Some(tuple))?
        } else {
            self.pop_node_kind(Kind::Type)
        };
        self.create_with_child(kind, params_type)
    }

    pub(super) fn pop_function_param_labels(&mut self, type_node: Option<Id>) -> R {
        if self.pop_node_kind(Kind::EmptyList).is_some() {
            return Ok(Some(self.create_node(Kind::LabelList)?));
        }
        let Some(type_node) = type_node else {
            return Ok(None);
        };
        if self.kind(type_node) != Some(Kind::Type) {
            return Ok(None);
        }

        let mut function_type = self.child_at(type_node, 0);
        if function_type.and_then(|id| self.kind(id)) == Some(Kind::DependentGenericType) {
            function_type = function_type
                .and_then(|id| self.child_at(id, 1))
                .and_then(|id| self.child_at(id, 0));
        }
        let Some(function_type) = function_type else {
            return Ok(None);
        };
        if !matches!(
            self.kind(function_type),
            Some(Kind::FunctionType | Kind::NoEscapeFunctionType)
        ) {
            return Ok(None);
        }

        let mut first_child_index = 0;
        for skipped in [
            Kind::SendingResultFunctionType,
            Kind::GlobalActorFunctionType,
            Kind::IsolatedAnyFunctionType,
            Kind::NonIsolatedCallerFunctionType,
        ] {
            if self.kind_of_child(function_type, first_child_index) == Some(skipped) {
                first_child_index += 1;
            }
        }
        if matches!(
            self.kind_of_child(function_type, first_child_index),
            Some(Kind::ThrowsAnnotation | Kind::TypedThrowsAnnotation)
        ) {
            first_child_index += 1;
        }
        if self.kind_of_child(function_type, first_child_index)
            == Some(Kind::ConcurrentFunctionType)
        {
            first_child_index += 1;
        }
        if self.kind_of_child(function_type, first_child_index) == Some(Kind::AsyncAnnotation) {
            first_child_index += 1;
        }

        let Some(parameter_type) = self.child_at(function_type, first_child_index) else {
            return Err(NotReadable);
        };
        if self.kind(parameter_type) != Some(Kind::ArgumentTuple) {
            return Err(NotReadable);
        }
        let Some(params) = self
            .child_at(parameter_type, 0)
            .and_then(|id| self.child_at(id, 0))
        else {
            return Err(NotReadable);
        };
        let num_params = if self.kind(params) == Some(Kind::Tuple) {
            self.children_len(params)
        } else {
            1
        };
        if num_params == 0 {
            return Ok(None);
        }

        let label_list = self.create_node(Kind::LabelList)?;
        let mut has_labels = false;
        for _ in 0..num_params {
            let Some(label) = self.pop_node() else {
                return Ok(None);
            };
            let label_kind = self.kind(label);
            if label_kind != Some(Kind::Identifier) && label_kind != Some(Kind::FirstElementMarker)
            {
                return Ok(None);
            }
            self.push_child(label_list, label);
            has_labels = has_labels || label_kind != Some(Kind::FirstElementMarker);
        }
        if !has_labels {
            return Ok(Some(self.create_node(Kind::LabelList)?));
        }
        self.reverse_children(label_list, 0);
        Ok(Some(label_list))
    }

    pub(super) fn pop_tuple(&mut self) -> R {
        let root = self.create_node(Kind::Tuple)?;
        if self.pop_node_kind(Kind::EmptyList).is_none() {
            loop {
                let first_element = self.pop_node_kind(Kind::FirstElementMarker).is_some();
                let element = self.create_node(Kind::TupleElement)?;
                let variadic = self.pop_node_kind(Kind::VariadicMarker);
                self.add_child(Some(element), variadic);
                if let Some(identifier) = self.pop_node_kind(Kind::Identifier) {
                    let text = self.text_of(identifier).unwrap_or_default().to_string();
                    let name = self.create_full(Kind::TupleElementName, Some(text), None)?;
                    self.push_child(element, name);
                }
                let Some(type_node) = self.pop_node_kind(Kind::Type) else {
                    return Ok(None);
                };
                self.push_child(element, type_node);
                self.push_child(root, element);
                if first_element {
                    break;
                }
            }
            self.reverse_children(root, 0);
        }
        self.create_type(Some(root))
    }

    pub(super) fn pop_type_list(&mut self) -> R {
        let root = self.create_node(Kind::TypeList)?;
        if self.pop_node_kind(Kind::EmptyList).is_none() {
            loop {
                let first_element = self.pop_node_kind(Kind::FirstElementMarker).is_some();
                let Some(type_node) = self.pop_node_kind(Kind::Type) else {
                    return Ok(None);
                };
                self.push_child(root, type_node);
                if first_element {
                    break;
                }
            }
            self.reverse_children(root, 0);
        }
        Ok(Some(root))
    }

    pub(super) fn pop_protocol(&mut self) -> R {
        if let Some(type_node) = self.pop_node_kind(Kind::Type) {
            if self.children_len(type_node) < 1 {
                return Ok(None);
            }
            if !self.is_protocol_node(Some(type_node)) {
                return Ok(None);
            }
            return Ok(Some(type_node));
        }
        let name = self.pop_node_if(is_decl_name_kind);
        let context = self.pop_context()?;
        let protocol = self.create_with_children(Kind::Protocol, &[context, name])?;
        self.create_type(protocol)
    }

    pub(super) fn demangle_bound_generics(&mut self, type_lists: &mut Vec<Id>) -> Res<bool> {
        loop {
            let type_list = self.create_node(Kind::TypeList)?;
            type_lists.push(type_list);
            while let Some(type_node) = self.pop_node_kind(Kind::Type) {
                self.push_child(type_list, type_node);
            }
            self.reverse_children(type_list, 0);
            if self.pop_node_kind(Kind::EmptyList).is_some() {
                break;
            }
            if self.pop_node_kind(Kind::FirstElementMarker).is_none() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub(super) fn demangle_bound_generic_type(&mut self) -> R {
        let mut type_lists: Vec<Id> = Vec::new();
        if !self.demangle_bound_generics(&mut type_lists)? {
            return Ok(None);
        }
        let Some(nominal) = self.pop_type_and_get_any_generic() else {
            return Ok(None);
        };
        let Some(bound) = self.demangle_bound_generic_args(Some(nominal), &type_lists, 0)? else {
            return Ok(None);
        };
        let type_node = self.create_type(Some(bound))?;
        self.add_substitution(type_node);
        Ok(type_node)
    }

    pub(super) fn demangle_bound_generic_args(
        &mut self,
        nominal_node: Option<Id>,
        type_lists: &[Id],
        type_list_index_start: usize,
    ) -> R {
        let Some(mut nominal) = nominal_node else {
            return Ok(None);
        };
        let mut type_list_index = type_list_index_start;
        if type_list_index >= type_lists.len() {
            return Ok(None);
        }
        if self.children_len(nominal) == 0 {
            return Ok(None);
        }
        let Some(context) = self.child_at(nominal, 0) else {
            return Ok(None);
        };
        let Some(nominal_kind) = self.kind(nominal) else {
            return Ok(None);
        };
        let consumes_generic_args = !is_non_consuming_generic_args_kind(nominal_kind);
        let args = type_lists[type_list_index];
        if consumes_generic_args {
            type_list_index += 1;
        }

        if type_list_index < type_lists.len() {
            let bound_parent = if self.kind(context) == Some(Kind::Extension) {
                let extended = self.child_at(context, 1);
                let bound =
                    self.demangle_bound_generic_args(extended, type_lists, type_list_index)?;
                let module = self.child_at(context, 0);
                let bound_parent = self.create_with_children(Kind::Extension, &[module, bound])?;
                if self.children_len(context) == 3 {
                    let signature = self.child_at(context, 2);
                    self.add_child(bound_parent, signature);
                }
                bound_parent
            } else {
                self.demangle_bound_generic_args(Some(context), type_lists, type_list_index)?
            };

            let Some(new_nominal) = self.create_with_child(nominal_kind, bound_parent)? else {
                return Ok(None);
            };
            for index in 1..self.children_len(nominal) {
                let child = self.child_at(nominal, index);
                self.add_child(Some(new_nominal), child);
            }
            nominal = new_nominal;
        }

        if !consumes_generic_args {
            return Ok(Some(nominal));
        }
        if self.children_len(args) == 0 {
            return Ok(Some(nominal));
        }

        let kind = match self.kind(nominal) {
            Some(Kind::Class) => Kind::BoundGenericClass,
            Some(Kind::Structure) => Kind::BoundGenericStructure,
            Some(Kind::Enum) => Kind::BoundGenericEnum,
            Some(Kind::Protocol) => Kind::BoundGenericProtocol,
            Some(Kind::TypeAlias) => Kind::BoundGenericTypeAlias,
            Some(Kind::Function | Kind::Constructor) => {
                return self.create_with_children(
                    Kind::BoundGenericFunction,
                    &[Some(nominal), Some(args)],
                );
            }
            _ => return Ok(None),
        };
        let nominal_type = self.create_type(Some(nominal))?;
        self.create_with_children(kind, &[nominal_type, Some(args)])
    }

    pub(super) fn demangle_metatype(&mut self) -> R {
        let kind = match self.next_char() {
            b'a' => Kind::TypeMetadataAccessFunction,
            b'i' => Kind::TypeMetadataInstantiationFunction,
            b'r' => Kind::TypeMetadataCompletionFunction,
            b'u' => Kind::MethodLookupFunction,
            // Metadata records and descriptors are data, not code.
            _ => return Err(NotReadable),
        };
        let type_node = self.pop_node_kind(Kind::Type);
        self.create_with_child(kind, type_node)
    }

    pub(super) fn demangle_archetype(&mut self) -> R {
        match self.next_char() {
            b'O' => {
                let defining_context = self.pop_context()?;
                self.create_with_child(Kind::OpaqueReturnTypeOf, defining_context)
            }
            b'o' => {
                let index = self.demangle_index();
                if index < 0 {
                    return Err(NotReadable);
                }
                let mut bound_generic_args: Vec<Id> = Vec::new();
                if !self.demangle_bound_generics(&mut bound_generic_args)? {
                    return Ok(None);
                }
                let Some(name) = self.pop_node() else {
                    return Ok(None);
                };
                let index_node = self.create_index_node(Kind::Index, index)?;
                let opaque =
                    self.create_with_children(Kind::OpaqueType, &[Some(name), Some(index_node)])?;
                let bound_generics = self.create_node(Kind::TypeList)?;
                for arg in bound_generic_args.iter().rev() {
                    self.push_child(bound_generics, *arg);
                }
                self.add_child(opaque, Some(bound_generics));
                let opaque_type = self.create_type(opaque)?;
                self.add_substitution(opaque_type);
                Ok(opaque_type)
            }
            b'r' => {
                let opaque = self.create_node(Kind::OpaqueReturnType)?;
                self.create_type(Some(opaque))
            }
            b'R' => {
                let ordinal = self.demangle_index();
                if ordinal < 0 {
                    return Ok(None);
                }
                let index = self.create_index_node(Kind::OpaqueReturnTypeIndex, ordinal)?;
                let opaque = self.create_with_child(Kind::OpaqueReturnType, Some(index))?;
                self.create_type(opaque)
            }
            b'x' => {
                let type_node = self.demangle_associated_type_simple(None)?;
                self.add_substitution(type_node);
                Ok(type_node)
            }
            b'X' => {
                let type_node = self.demangle_associated_type_compound(None)?;
                self.add_substitution(type_node);
                Ok(type_node)
            }
            b'y' => {
                let base = self.demangle_generic_param_index()?;
                let type_node = self.demangle_associated_type_simple(base)?;
                self.add_substitution(type_node);
                Ok(type_node)
            }
            b'Y' => {
                let base = self.demangle_generic_param_index()?;
                let type_node = self.demangle_associated_type_compound(base)?;
                self.add_substitution(type_node);
                Ok(type_node)
            }
            b'z' => {
                let base = self.get_dependent_generic_param_type(0, 0)?;
                let type_node = self.demangle_associated_type_simple(base)?;
                self.add_substitution(type_node);
                Ok(type_node)
            }
            b'Z' => {
                let base = self.get_dependent_generic_param_type(0, 0)?;
                let type_node = self.demangle_associated_type_compound(base)?;
                self.add_substitution(type_node);
                Ok(type_node)
            }
            // Packs and associated type references: not read here.
            _ => Err(NotReadable),
        }
    }

    pub(super) fn demangle_associated_type_simple(&mut self, base: Option<Id>) -> R {
        let associated_type_name = self.pop_assoc_type_name()?;
        let base_type = match base {
            Some(base) => self.create_type(Some(base))?,
            None => self.pop_node_kind(Kind::Type),
        };
        let member = self.create_with_children(
            Kind::DependentMemberType,
            &[base_type, associated_type_name],
        )?;
        self.create_type(member)
    }

    pub(super) fn demangle_associated_type_compound(&mut self, base: Option<Id>) -> R {
        let mut names: Vec<Id> = Vec::new();
        loop {
            let first_element = self.pop_node_kind(Kind::FirstElementMarker).is_some();
            let Some(name) = self.pop_assoc_type_name()? else {
                return Ok(None);
            };
            names.push(name);
            if first_element {
                break;
            }
        }
        let mut base_type = match base {
            Some(base) => self.create_type(Some(base))?,
            None => self.pop_node_kind(Kind::Type),
        };
        while let Some(name) = names.pop() {
            let dependent = self.create_node(Kind::DependentMemberType)?;
            let dependent = self.add_child(Some(dependent), base_type);
            let with_name = self.add_child(dependent, Some(name));
            base_type = self.create_type(with_name)?;
        }
        Ok(base_type)
    }

    pub(super) fn pop_assoc_type_name(&mut self) -> R {
        let protocol = self.pop_node_kind(Kind::Type);
        if protocol.is_some() && !self.is_protocol_node(protocol) {
            return Ok(None);
        }
        let identifier = self.pop_node_kind(Kind::Identifier);
        let associated_type =
            self.create_with_child(Kind::DependentAssociatedTypeRef, identifier)?;
        self.add_child(associated_type, protocol);
        Ok(associated_type)
    }

    pub(super) fn get_dependent_generic_param_type(&mut self, depth: i64, index: i64) -> R {
        if depth < 0 || index < 0 {
            return Ok(None);
        }
        let param = self.create_node(Kind::DependentGenericParamType)?;
        let depth_node = self.create_index_node(Kind::Index, depth)?;
        self.push_child(param, depth_node);
        let index_node = self.create_index_node(Kind::Index, index)?;
        self.push_child(param, index_node);
        Ok(Some(param))
    }

    pub(super) fn demangle_generic_param_index(&mut self) -> R {
        if self.next_if("d") {
            let depth = self.demangle_index() + 1;
            let index = self.demangle_index();
            return self.get_dependent_generic_param_type(depth, index);
        }
        if self.next_if("z") {
            return self.get_dependent_generic_param_type(0, 0);
        }
        if self.peek_char() == b's' {
            // A constrained existential's Self: not read here.
            return Err(NotReadable);
        }
        let index = self.demangle_index() + 1;
        self.get_dependent_generic_param_type(0, index)
    }
}
