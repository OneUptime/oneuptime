//! A value made into another kind of value, or copied, in a loop of its own.
//!
//! A script hands on values that nest a thousand levels deep. What calls itself for each of them
//! takes that many steps of the thread's stack, and a server's thread, which has 2 MB, holds only
//! small ones: past its end the whole server stops.

/// What a value is made into.
pub(crate) trait Made: Sized {
    /// The list of `items`.
    fn list(items: Vec<Self>) -> Self;

    /// The object with `fields`, in their order.
    fn object(fields: Vec<(String, Self)>) -> Self;
}

/// What is made of one value: all of it, or, of a list or an object, what is in it one by one.
pub(crate) enum Opened<T, Items, Fields> {
    Whole(T),
    List(Items),
    Object(Fields),
}

/// A list or an object on the way: what is left to make, and what is made.
enum Half<T, Items, Fields> {
    List(Items, Vec<T>),
    Object(Fields, Vec<(String, T)>),
}

impl<T: Made, Items: Iterator, Fields: Iterator> Half<T, Items, Fields> {
    /// What was opened, as far as it is made.
    fn of(opened: Opened<T, Items, Fields>) -> Result<T, Self> {
        match opened {
            Opened::Whole(made) => Ok(made),
            Opened::List(items) => {
                let made = Vec::with_capacity(items.size_hint().0);
                Err(Self::List(items, made))
            }
            Opened::Object(fields) => {
                let made = Vec::with_capacity(fields.size_hint().0);
                Err(Self::Object(fields, made))
            }
        }
    }

    fn made(self) -> T {
        match self {
            Self::List(_, items) => T::list(items),
            Self::Object(_, fields) => T::object(fields),
        }
    }
}

/// `value` with each value in it made as `open` says.
pub(crate) fn remade<S, T, Items, Fields>(
    value: S,
    open: impl Fn(S) -> Opened<T, Items, Fields>,
) -> T
where
    T: Made,
    Items: Iterator<Item = S>,
    Fields: Iterator<Item = (String, S)>,
{
    let mut current = match Half::of(open(value)) {
        Ok(made) => return made,
        Err(half) => half,
    };
    // The ones it is in, the innermost last, each with the name of the field it is in there.
    let mut around: Vec<(Half<T, Items, Fields>, String)> = Vec::new();
    loop {
        // Makes what is in it, up to its end or to the next list or object.
        let inner = match &mut current {
            Half::List(items, made) => loop {
                match items.next().map(|item| Half::of(open(item))) {
                    Some(Ok(item)) => made.push(item),
                    Some(Err(inner)) => break Some((inner, String::new())),
                    None => break None,
                }
            },
            Half::Object(fields, made) => loop {
                match fields
                    .next()
                    .map(|(name, field)| (name, Half::of(open(field))))
                {
                    Some((name, Ok(field))) => made.push((name, field)),
                    Some((name, Err(inner))) => break Some((inner, name)),
                    None => break None,
                }
            },
        };
        if let Some((inner, name)) = inner {
            around.push((std::mem::replace(&mut current, inner), name));
            continue;
        }
        let Some((outer, name)) = around.pop() else {
            return current.made();
        };
        let made = std::mem::replace(&mut current, outer).made();
        match &mut current {
            Half::List(_, items) => items.push(made),
            Half::Object(_, fields) => fields.push((name, made)),
        }
    }
}
