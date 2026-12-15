use std::io;

use crate::protocol_error;

pub struct Body<'a> {
    rest: &'a [u8],
}

impl<'a> Body<'a> {
    pub fn new(body: &'a [u8]) -> Self {
        Self { rest: body }
    }
}
