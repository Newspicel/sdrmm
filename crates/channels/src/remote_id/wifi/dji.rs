use crate::remote_id::dji::{Flags, Report, flight};

pub(crate) const OUIS: [[u8; 3]; 4] = [
    [0x60, 0x60, 0x1F],
    [0x48, 0x1C, 0xB9],
    [0x34, 0xD2, 0x62],
    [0x26, 0x37, 0x12],
];
const FLIGHT_INFO: u8 = 0x10;
const HEADER: usize = 8;

pub(crate) fn is_drone_id(data: &[u8]) -> bool {
    OUIS.iter().any(|oui| data.starts_with(oui))
        && data.get(6) == Some(&FLIGHT_INFO)
        && matches!(data.get(7), Some(1 | 2))
}

pub(crate) fn report(data: &[u8]) -> Option<Report> {
    flight(*data.get(7)?, data.get(HEADER..)?, Flags::Ignored)
}

#[cfg(test)]
mod tests {
    use crate::remote_id::OperatorLocationType;
    use crate::remote_id::RemoteIdMessage;

    use super::{is_drone_id, report};
    use crate::remote_id::ble::tests::bytes;

    const ELEMENT: &str = "26371258621310024d06331f455055475430373837475753354949365a66140044b77c005900e400100e480de803b01d68757c1c00000000ec29bc00066cc60159b7ddff489b5cffdc070038343432363336000000000000000000000000";

    #[test]
    fn a_version_two_flight_record_decodes() {
        let data = bytes(ELEMENT);
        assert!(is_drone_id(&data));
        let found = report(&data).unwrap().messages;
        assert!(matches!(
            &found[0],
            RemoteIdMessage::BasicId { uas_id, .. } if uas_id == "EPUGT0787GWS5II6"
        ));
        let RemoteIdMessage::Location(location) = &found[1] else {
            panic!("{found:?}");
        };
        assert!((location.lon.unwrap() - 7.660_07).abs() < 1e-4);
        assert!((location.lat.unwrap() - 46.830_1).abs() < 1e-4);
        assert_eq!(location.geodetic_altitude_m, Some(89.0));
        assert_eq!(location.height_m, Some(22.8));
        assert_eq!(location.vertical_speed_mps, Some(10.0));
        assert!((location.speed_mps.unwrap() - 49.52).abs() < 0.01);
        let RemoteIdMessage::System(system) = &found[2] else {
            panic!("{found:?}");
        };
        assert_eq!(
            system.operator_location_type,
            OperatorLocationType::LiveGnss
        );
        assert!(matches!(
            &found[3],
            RemoteIdMessage::OperatorId { operator_id, .. } if operator_id == "8442636"
        ));
    }

    #[test]
    fn other_vendor_elements_are_not_drone_id() {
        assert!(!is_drone_id(&bytes("0050f2020101000003a4")));
        assert!(!is_drone_id(&bytes("60601f5862131003")));
        assert!(report(&bytes("60601f58621310020000")).is_none());
    }
}
