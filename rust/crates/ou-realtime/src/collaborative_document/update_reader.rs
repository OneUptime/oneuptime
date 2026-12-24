//! The bytes of a Yjs update, as a page sends an edit and as a document is stored, read item by
//! item before the library that applies them gets them.
//!
//! That library calls itself for every list or map in another in a value, for every element in
//! another that is deleted, and for every gap in a page's items that no item follows, as often as
//! the bytes say: a thread's stack that runs out of room ends the process. What goes on further
//! than anybody writes is refused here.

use super::*;
use std::borrow::Cow;
use std::ops::Range;
use yrs::encoding::read::{Error, Read};
use yrs::encoding::write::Write;
use yrs::updates::decoder::{Decoder, DecoderV1};
use yrs::ClientID;

/// How deep the lists and maps of one value may be in each other: the editor writes a text, a
/// number or a flag.
const MAX_NESTED_VALUES: usize = 64;

/// How deep the elements of a document may be in each other. A list in a list is two.
pub(super) const MAX_NESTED_ELEMENTS: usize = 200;

/// How many gaps in the items of its pages an update may have that no item follows. Yjs writes
/// none.
const MAX_GAPS_WITHOUT_ITEM: usize = 100;

/// The byte a list starts with among values, and a map.
const LIST: u8 = 117;
const MAP: u8 = 118;

/// Where an item says it is.
#[derive(Debug, Clone, Copy)]
pub(super) enum Place {
    /// At the top of the document.
    Top,
    /// In an element.
    In(ID),
    /// Where the item to its left is, or, while that has no place, the one to its right.
    Beside(Option<ID>, Option<ID>),
    /// Nowhere: it was collected, and only its numbers are left.
    Nowhere,
}

/// An item of an update.
pub(super) struct UpdateItem {
    pub(super) id: ID,
    pub(super) place: Place,
    /// The attribute it is a value of, if it names one.
    pub(super) attribute: Option<Arc<str>>,
    pub(super) content: ItemContent,
}

/// Hands each item of `update` to `each`, with where in the update it is written, and answers with
/// what the update deletes.
pub(super) fn read_update(
    update: &[u8],
    mut each: impl FnMut(UpdateItem, Range<usize>),
) -> Result<IdSet, Error> {
    let mut decoder = BoundedDecoder(DecoderV1::from(update));
    let mut pages = HashSet::new();
    let mut gaps = 0;
    let page_count: u32 = decoder.read_var()?;
    for _ in 0..page_count {
        let block_count: u32 = decoder.read_var()?;
        let page = decoder.read_client()?;
        let mut clock: u32 = decoder.read_var()?;
        let mut follows_item = false;
        for _ in 0..block_count {
            let start = update.len() - decoder.bytes_left()?;
            let id = ID::new(page, clock);
            let info = decoder.read_info()?;
            let item = match info {
                BLOCK_SKIP_REF_NUMBER => None,
                BLOCK_GC_REF_NUMBER => Some(UpdateItem {
                    id,
                    place: Place::Nowhere,
                    attribute: None,
                    content: ItemContent::Deleted(decoder.read_numbers()?),
                }),
                info => Some(read_item(&mut decoder, id, info)?),
            };
            let len = match item {
                None => decoder.read_numbers()?,
                Some(item) => {
                    let len = item.content.len_utf16();
                    if len > 0 {
                        each(item, start..update.len() - decoder.bytes_left()?);
                    }
                    len
                }
            };
            if info == BLOCK_SKIP_REF_NUMBER {
                gaps += usize::from(!follows_item);
                follows_item = false;
            } else {
                follows_item |= len > 0;
            }
            clock = clock.checked_add(len).ok_or(Error::UnexpectedValue)?;
        }
        gaps += usize::from(!follows_item);
        if gaps > MAX_GAPS_WITHOUT_ITEM {
            return Err(refused("too many of its gaps have no item after them"));
        }
        if !pages.insert(page) {
            return Err(refused("it has the items of a page twice"));
        }
    }
    IdSet::decode(&mut decoder)
}

fn refused(why: &str) -> Error {
    Error::Custom(why.to_owned())
}

fn read_item(decoder: &mut BoundedDecoder<'_>, id: ID, info: u8) -> Result<UpdateItem, Error> {
    let left = match info & HAS_ORIGIN {
        0 => None,
        _ => Some(decoder.read_left_id()?),
    };
    let right = match info & HAS_RIGHT_ORIGIN {
        0 => None,
        _ => Some(decoder.read_right_id()?),
    };
    let mut attribute = None;
    let place = if left.is_some() || right.is_some() {
        Place::Beside(left, right)
    } else {
        let place = if decoder.read_parent_info()? {
            decoder.read_string()?;
            Place::Top
        } else {
            Place::In(decoder.read_left_id()?)
        };
        if info & HAS_PARENT_SUB != 0 {
            attribute = Some(Arc::from(decoder.read_string()?));
        }
        place
    };
    Ok(UpdateItem {
        id,
        place,
        attribute,
        content: ItemContent::decode(decoder, info)?,
    })
}

/// Reads `update` to its end: whether it brings elements, or why it is refused.
pub(crate) fn check_update(update: &[u8]) -> Result<bool, Error> {
    let mut brings_elements = false;
    read_update(update, |item, _| {
        brings_elements |= matches!(item.content, ItemContent::Type(_));
    })?;
    Ok(brings_elements)
}

/// Reads what a page says it has of a document to the end of its entries. The library makes room
/// for as many as the page says there are before it reads the first.
pub(crate) fn check_state_vector(state_vector: &[u8]) -> Result<(), Error> {
    let mut decoder = DecoderV1::from(state_vector);
    let entries: u32 = decoder.read_var()?;
    for _ in 0..entries {
        decoder.read_client()?;
        decoder.read_var::<u32>()?;
    }
    Ok(())
}

/// What the library is to read of `document`, which is all of its edits merged: all of it but what
/// Yjs drops, for some of which the library would refuse the document, and some it would keep.
///
/// Refuses a document whose elements are more than [`MAX_NESTED_ELEMENTS`] in each other: read,
/// written or deleted, each is a step of the thread's stack.
pub(crate) fn check_document(document: &[u8]) -> Result<Cow<'_, [u8]>, Error> {
    let mut items = Vec::new();
    read_update(document, |item, bytes| {
        items.push(PlacedItem {
            bytes,
            first: item.id,
            len: item.content.len_utf16(),
            place: item.place,
            is_element: matches!(item.content, ItemContent::Type(_)),
        });
    })?;
    items.sort_unstable_by_key(|item| item.first);
    let mut nesting = Nesting {
        depths: vec![Depth::NotLookedUp; items.len()],
        items,
    };
    let mut path = Vec::new();
    for item in 0..nesting.items.len() {
        path.push(item);
        while let Some(&at) = path.last() {
            if !matches!(
                nesting.depths[at],
                Depth::NotLookedUp | Depth::BeingLookedUp
            ) {
                path.pop();
                continue;
            }
            nesting.depths[at] = Depth::BeingLookedUp;
            match nesting.look_up(at) {
                Err(first) => path.push(first),
                Ok(Depth::Known(depth))
                    if nesting.items[at].is_element && depth >= MAX_NESTED_ELEMENTS =>
                {
                    return Err(refused("its elements are nested too deeply"));
                }
                Ok(depth) => nesting.depths[at] = depth,
            }
        }
    }
    Ok(nesting.without_dropped(document))
}

/// What tells how deep an item is.
struct PlacedItem {
    /// Where in the document it is written.
    bytes: Range<usize>,
    first: ID,
    len: u32,
    place: Place,
    is_element: bool,
}

/// How many elements an item is in.
#[derive(Clone, Copy)]
enum Depth {
    NotLookedUp,
    /// Met again meanwhile, it is in a circle: none of that is ever placed.
    BeingLookedUp,
    /// What it names is not in the document, or not yet.
    NoPlace,
    /// It was collected, is in what is no element, such as a text, or is in or beside such an item.
    Dropped,
    Known(usize),
}

struct Nesting {
    /// By their numbers.
    items: Vec<PlacedItem>,
    depths: Vec<Depth>,
}

impl Nesting {
    /// The depth of the item at `at`, or the item to look up before.
    fn look_up(&self, at: usize) -> Result<Depth, usize> {
        Ok(match self.items[at].place {
            Place::Nowhere => Depth::Dropped,
            Place::Top => Depth::Known(0),
            Place::In(id) => match self.holding(id) {
                None => Depth::NoPlace,
                Some(holder) => match self.depth_of(holder)? {
                    Depth::Known(depth) if self.items[holder].is_element => Depth::Known(depth + 1),
                    Depth::Known(_) => Depth::Dropped,
                    depth => depth,
                },
            },
            Place::Beside(left, right) => {
                let depth_beside = |id: Option<ID>| match id.map(|id| self.holding(id)) {
                    None => Ok(None),
                    Some(None) => Ok(Some(Depth::NoPlace)),
                    Some(Some(neighbour)) => self.depth_of(neighbour).map(Some),
                };
                match (depth_beside(left)?, depth_beside(right)?) {
                    // The library waits for the one that is not here yet.
                    (Some(Depth::Dropped), Some(Depth::NoPlace))
                    | (Some(Depth::NoPlace), Some(Depth::Dropped)) => Depth::NoPlace,
                    (Some(Depth::Dropped), _) | (_, Some(Depth::Dropped)) => Depth::Dropped,
                    (Some(Depth::Known(depth)), _) | (_, Some(Depth::Known(depth))) => {
                        Depth::Known(depth)
                    }
                    _ => Depth::NoPlace,
                }
            }
        })
    }

    /// The depth of the item at `at`, which something names, or that it is to be looked up before.
    fn depth_of(&self, at: usize) -> Result<Depth, usize> {
        match self.depths[at] {
            Depth::NotLookedUp => Err(at),
            Depth::BeingLookedUp => Ok(Depth::NoPlace),
            depth => Ok(depth),
        }
    }

    /// `document` with each item that is dropped collected: only its numbers are left.
    fn without_dropped<'a>(&self, document: &'a [u8]) -> Cow<'a, [u8]> {
        let mut dropped: Vec<&PlacedItem> = self
            .items
            .iter()
            .zip(&self.depths)
            .filter(|(item, depth)| {
                matches!(depth, Depth::Dropped) && !matches!(item.place, Place::Nowhere)
            })
            .map(|(item, _)| item)
            .collect();
        if dropped.is_empty() {
            return Cow::Borrowed(document);
        }
        dropped.sort_unstable_by_key(|item| item.bytes.start);
        let mut kept = Vec::with_capacity(document.len());
        let mut end = 0;
        for item in dropped {
            kept.extend_from_slice(&document[end..item.bytes.start]);
            kept.push(BLOCK_GC_REF_NUMBER);
            kept.write_var(item.len);
            end = item.bytes.end;
        }
        kept.extend_from_slice(&document[end..]);
        Cow::Owned(kept)
    }

    /// The item that has the number `id`.
    fn holding(&self, id: ID) -> Option<usize> {
        let at = self
            .items
            .partition_point(|item| item.first <= id)
            .checked_sub(1)?;
        let item = &self.items[at];
        (item.first.client == id.client && id.clock - item.first.clock < item.len).then_some(at)
    }
}

/// Reads as [`DecoderV1`] does, except for a value of more than [`MAX_NESTED_VALUES`] lists and
/// maps in each other.
struct BoundedDecoder<'a>(DecoderV1<'a>);

impl BoundedDecoder<'_> {
    /// How many bytes are still to be read.
    fn bytes_left(&mut self) -> Result<usize, Error> {
        Ok(self.0.read_to_end()?.len())
    }

    /// How many numbers a gap has, or what was collected: one at least.
    fn read_numbers(&mut self) -> Result<u32, Error> {
        match self.read_var()? {
            0 => Err(Error::UnexpectedValue),
            len => Ok(len),
        }
    }

    /// A value of at most `levels` lists and maps in each other.
    fn read_value(&mut self, levels: usize) -> Result<Any, Error> {
        let first = self.read_u8()?;
        if !matches!(first, LIST | MAP) {
            return Any::decode(&mut AfterFirst {
                first: Some(first),
                rest: &mut self.0,
            });
        }
        let levels = levels
            .checked_sub(1)
            .ok_or_else(|| refused("one of its values is nested too deeply"))?;
        let len: usize = self.read_var()?;
        if first == LIST {
            let mut values = Vec::new();
            for _ in 0..len {
                values.push(self.read_value(levels)?);
            }
            return Ok(Any::Array(values.into()));
        }
        let mut values = HashMap::new();
        for _ in 0..len {
            let key = self.read_string()?.to_owned();
            values.insert(key, self.read_value(levels)?);
        }
        Ok(Any::Map(Arc::new(values)))
    }
}

/// What a value is read from whose first byte has been read already.
struct AfterFirst<'a, 'b> {
    first: Option<u8>,
    rest: &'a mut DecoderV1<'b>,
}

impl Read for AfterFirst<'_, '_> {
    fn read_exact(&mut self, len: usize) -> Result<&[u8], Error> {
        self.rest.read_exact(len)
    }

    fn read_u8(&mut self) -> Result<u8, Error> {
        match self.first.take() {
            Some(first) => Ok(first),
            None => self.rest.read_u8(),
        }
    }
}

impl Read for BoundedDecoder<'_> {
    fn read_exact(&mut self, len: usize) -> Result<&[u8], Error> {
        self.0.read_exact(len)
    }

    fn read_u8(&mut self) -> Result<u8, Error> {
        self.0.read_u8()
    }
}

impl Decoder for BoundedDecoder<'_> {
    fn reset_ds_cur_val(&mut self) {
        self.0.reset_ds_cur_val();
    }

    fn read_ds_clock(&mut self) -> Result<u32, Error> {
        self.0.read_ds_clock()
    }

    fn read_ds_len(&mut self) -> Result<u32, Error> {
        self.0.read_ds_len()
    }

    fn read_left_id(&mut self) -> Result<ID, Error> {
        self.0.read_left_id()
    }

    fn read_right_id(&mut self) -> Result<ID, Error> {
        self.0.read_right_id()
    }

    fn read_client(&mut self) -> Result<ClientID, Error> {
        self.0.read_client()
    }

    fn read_info(&mut self) -> Result<u8, Error> {
        self.0.read_info()
    }

    fn read_parent_info(&mut self) -> Result<bool, Error> {
        self.0.read_parent_info()
    }

    fn read_type_ref(&mut self) -> Result<u8, Error> {
        self.0.read_type_ref()
    }

    fn read_len(&mut self) -> Result<u32, Error> {
        self.0.read_len()
    }

    fn read_any(&mut self) -> Result<Any, Error> {
        self.read_value(MAX_NESTED_VALUES)
    }

    fn read_json(&mut self) -> Result<Any, Error> {
        self.0.read_json()
    }

    fn read_key(&mut self) -> Result<Arc<str>, Error> {
        self.0.read_key()
    }

    fn read_to_end(&mut self) -> Result<&[u8], Error> {
        self.0.read_to_end()
    }
}
