use super::AlpError;

/// One multicast of the link mapping table (A/330 Table 7.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Multicast {
    pub plp: u8,
    pub source: [u8; 4],
    pub destination: [u8; 4],
    pub source_port: u16,
    pub destination_port: u16,
    pub sub_stream: Option<u8>,
    pub context: Option<u8>,
}

/// The multicasts a link mapping table lists, PLP by PLP.
#[derive(Clone, Debug)]
pub struct LinkMappings<'a> {
    table: &'a [u8],
    at: usize,
    plps_left: usize,
    plp: u8,
    multicasts_left: usize,
}

impl<'a> LinkMappings<'a> {
    /// Reads the table an ALP signalling packet of type 0x01 carries.
    pub fn new(table: &'a [u8]) -> Result<Self, AlpError> {
        let first = *table.first().ok_or(AlpError::Short)?;
        Ok(Self {
            table,
            at: 1,
            plps_left: usize::from(first >> 2) + 1,
            plp: 0,
            multicasts_left: 0,
        })
    }

    fn multicast(&mut self) -> Result<Multicast, AlpError> {
        let field = self
            .table
            .get(self.at..self.at + 13)
            .ok_or(AlpError::Short)?;
        let flags = field[12];
        let mut multicast = Multicast {
            plp: self.plp,
            source: [field[0], field[1], field[2], field[3]],
            destination: [field[4], field[5], field[6], field[7]],
            source_port: u16::from_be_bytes([field[8], field[9]]),
            destination_port: u16::from_be_bytes([field[10], field[11]]),
            sub_stream: None,
            context: None,
        };
        self.at += 13;
        if flags >> 7 == 1 {
            multicast.sub_stream = Some(self.byte()?);
        }
        if flags >> 6 & 1 == 1 {
            multicast.context = Some(self.byte()?);
        }
        Ok(multicast)
    }

    fn byte(&mut self) -> Result<u8, AlpError> {
        let byte = *self.table.get(self.at).ok_or(AlpError::Short)?;
        self.at += 1;
        Ok(byte)
    }
}

impl Iterator for LinkMappings<'_> {
    type Item = Result<Multicast, AlpError>;

    fn next(&mut self) -> Option<Self::Item> {
        while self.multicasts_left == 0 {
            if self.plps_left == 0 {
                return None;
            }
            self.plps_left -= 1;
            let Some(&[plp, multicasts]) = self.table.get(self.at..self.at + 2) else {
                self.plps_left = 0;
                return Some(Err(AlpError::Short));
            };
            let field = [plp, multicasts];
            self.plp = field[0] >> 2;
            self.multicasts_left = usize::from(field[1]);
            self.at += 2;
        }
        self.multicasts_left -= 1;
        let multicast = self.multicast();
        if multicast.is_err() {
            self.plps_left = 0;
            self.multicasts_left = 0;
        }
        Some(multicast)
    }
}
