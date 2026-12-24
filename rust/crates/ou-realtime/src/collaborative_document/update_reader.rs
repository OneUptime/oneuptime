//! The bytes of a Yjs update, as a page sends an edit and as a document is stored, read item by
//! item before the library that applies them gets them.
//!
//! That library calls itself for every list or map in another in a value, for every element in
//! another that is deleted, and for every gap in a page's items that no item follows, as often as
//! the bytes say: a thread's stack that runs out of room ends the process. What goes on further
//! than anybody writes is refused here.

use super::*;
use yrs::encoding::read::{Error, Read};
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
}

/// An item of an update.
pub(super) struct UpdateItem {
    pub(super) id: ID,
    pub(super) place: Place,
    /// The attribute it is a value of, if it names one.
    pub(super) attribute: Option<Arc<str>>,
    pub(super) content: ItemContent,
}

/// Hands each item of `update` to `each`, and answers with what the update deletes.
pub(super) fn read_update(update: &[u8], mut each: impl FnMut(UpdateItem)) -> Result<IdSet, Error> {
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
            let info = decoder.read_info()?;
            let len = match info {
                // The numbers of a gap, or of what was collected.
                BLOCK_SKIP_REF_NUMBER | BLOCK_GC_REF_NUMBER => match decoder.read_var()? {
                    0 => return Err(Error::UnexpectedValue),
                    len => len,
                },
                info => {
                    let item = read_item(&mut decoder, ID::new(page, clock), info)?;
                    let len = item.content.len_utf16();
                    if len > 0 {
                        each(item);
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
    read_update(update, |item| {
        brings_elements |= matches!(item.content, ItemContent::Type(_));
    })?;
    Ok(brings_elements)
}

/// Refuses a document whose elements are more than [`MAX_NESTED_ELEMENTS`] in each other: read,
/// written or deleted, each is a step of the thread's stack. `document` is all of its edits
/// merged.
pub(crate) fn check_nesting(document: &[u8]) -> Result<(), Error> {
    let mut items = Vec::new();
    read_update(document, |item| {
        items.push(PlacedItem {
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
            if matches!(nesting.depths[at], Depth::Known(_) | Depth::NoPlace) {
                path.pop();
                continue;
            }
            nesting.depths[at] = Depth::BeingLookedUp;
            match nesting.look_up(at) {
                Err(first) => path.push(first),
                Ok(None) => nesting.depths[at] = Depth::NoPlace,
                Ok(Some(depth)) if nesting.items[at].is_element && depth >= MAX_NESTED_ELEMENTS => {
                    return Err(refused("its elements are nested too deeply"));
                }
                Ok(Some(depth)) => nesting.depths[at] = Depth::Known(depth),
            }
        }
    }
    Ok(())
}

/// What tells how deep an item is.
struct PlacedItem {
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
    Known(usize),
}

struct Nesting {
    /// By their numbers.
    items: Vec<PlacedItem>,
    depths: Vec<Depth>,
}

impl Nesting {
    /// How many elements the item at `at` is in, none if it has no place, or the item to look up
    /// before.
    fn look_up(&self, at: usize) -> Result<Option<usize>, usize> {
        match self.items[at].place {
            Place::Top => Ok(Some(0)),
            Place::In(element) => Ok(self.depth_of(Some(element))?.map(|depth| depth + 1)),
            Place::Beside(left, right) => match self.depth_of(left)? {
                Some(depth) => Ok(Some(depth)),
                None => self.depth_of(right),
            },
        }
    }

    fn depth_of(&self, id: Option<ID>) -> Result<Option<usize>, usize> {
        let Some(at) = id.and_then(|id| self.holding(id)) else {
            return Ok(None);
        };
        match self.depths[at] {
            Depth::NotLookedUp => Err(at),
            Depth::BeingLookedUp | Depth::NoPlace => Ok(None),
            Depth::Known(depth) => Ok(Some(depth)),
        }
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
