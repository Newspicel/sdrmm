use super::*;

#[test]
fn x25_data_packet_with_m_bit_reassembles() {
    let p1 = [0x10, 0x23, 0b0101_0010, 0xAA, 0xBB];
    let p2 = [0x10, 0x23, 0b0100_0100, 0xCC];
    let d1 = parse_x25(&p1).unwrap();
    assert_eq!(d1.kind, "data");
    assert_eq!(d1.ps, Some(1));
    assert_eq!(d1.pr, Some(2));
    assert!(d1.more);
    let d2 = parse_x25(&p2).unwrap();
    assert!(!d2.more);
    let mut r = X25Reassembler::new();
    assert_eq!(r.push("800F5C", "10A234", &d1, 0.0), None);
    assert_eq!(
        r.push("800F5C", "10A234", &d2, 1.0),
        Some(vec![0xAA, 0xBB, 0xCC])
    );
}

#[test]
fn x25_fragments_of_two_aircraft_on_one_lcn_stay_apart() {
    let head = |byte: u8| parse_x25(&[0x10, 0x01, 0b0001_0000, byte]).unwrap();
    let tail = |byte: u8| parse_x25(&[0x10, 0x01, 0b0000_0010, byte]).unwrap();
    let mut r = X25Reassembler::new();
    assert_eq!(r.push("800F5C", "10A234", &head(0xA1), 0.0), None);
    assert_eq!(r.push("4CA123", "10A234", &head(0xB1), 0.5), None);
    assert_eq!(
        r.push("800F5C", "10A234", &tail(0xA2), 1.0),
        Some(vec![0xA1, 0xA2])
    );
    assert_eq!(
        r.push("4CA123", "10A234", &tail(0xB2), 1.5),
        Some(vec![0xB1, 0xB2])
    );
}

#[test]
fn an_x25_packet_whose_tail_never_came_is_booked_lost() {
    let head = parse_x25(&[0x10, 0x01, 0b0001_0000, 0xA1]).unwrap();
    let tail = parse_x25(&[0x10, 0x01, 0b0000_0010, 0xA2]).unwrap();
    let mut r = X25Reassembler::new();
    assert_eq!(r.push("800F5C", "10A234", &head, 0.0), None);
    assert_eq!(r.push("800F5C", "10A234", &tail, 61.0), Some(vec![0xA2]));
    assert_eq!(r.lost.rejected(), 1);
}

#[test]
fn esis_ish_parses_net() {
    let mut b = vec![0x82, 0x0E, 0x01, 0x00, 0x04, 0x02, 0x58, 0x00, 0x00];
    b.push(3);
    b.extend([0x47, 0x00, 0x27]);
    let v = parse_network(&b, Some(true)).unwrap();
    assert_eq!(v["protocol"], "ES-IS");
    assert_eq!(v["type"], "ISH");
    assert_eq!(v["holding_time_s"], 600);
    assert_eq!(v["addresses"][0], "470027");
}

#[test]
fn idrp_update_attributes_and_nlri() {
    let mut b = vec![0x83, 0x00, 0x00, 0x02];
    b.extend(7u32.to_be_bytes());
    b.extend(3u32.to_be_bytes());
    b.extend([0, 0]);
    b.extend([0u8; 16]);
    b.extend([0x00, 0x01]);
    b.extend(0xDEADBEEFu32.to_be_bytes());
    let attrs: &[u8] = &[0x00, 7, 0x00, 0x01, 5, 0x00, 13, 0x00, 0x01, 2];
    b.extend((attrs.len() as u16).to_be_bytes());
    b.extend(attrs);
    let prefixes: &[u8] = &[24, 0x47, 0x00, 0x27];
    b.extend([1, 1, 0x81]);
    b.extend((prefixes.len() as u16).to_be_bytes());
    b.extend(prefixes);
    let total = b.len() as u16;
    b[1..3].copy_from_slice(&total.to_be_bytes());

    let v = parse_network(&b, Some(true)).unwrap();
    assert_eq!(v["type"], "UPDATE");
    assert_eq!(v["sequence"], 7);
    assert_eq!(v["ack"], 3);
    let u = &v["update"];
    assert_eq!(u["withdrawn_routes"][0], "deadbeef");
    assert_eq!(u["path_attributes"][0]["type"], "multi-exit-disc");
    assert_eq!(u["path_attributes"][0]["value"], 5);
    assert_eq!(u["path_attributes"][1]["type"], "rd-hop-count");
    assert_eq!(u["path_attributes"][1]["value"], 2);
    assert_eq!(u["nlri"][0]["clnp"], true);
    assert_eq!(u["nlri"][0]["prefixes"][0], "470027/24");
}

#[test]
fn idrp_keepalive_parses() {
    let b = [0x83, 0x00, 0x0C, 0x04, 0x00, 0x00, 0x00, 0x2A, 0, 0, 0, 0];
    let v = parse_network(&b, Some(true)).unwrap();
    assert_eq!(v["protocol"], "IDRP");
    assert_eq!(v["type"], "KEEPALIVE");
    assert_eq!(v["sequence"], 42);
    assert_eq!(v["bispdu_len"], 12);
}

fn idrp_pdu(pdu_type: u8, body: &[u8]) -> Vec<u8> {
    let mut b = vec![0x83, 0x00, 0x00, pdu_type];
    b.extend([0u8; 8]);
    b.extend([0u8; 2]);
    b.extend([0u8; 16]);
    b.extend_from_slice(body);
    let total = b.len() as u16;
    b[1..3].copy_from_slice(&total.to_be_bytes());
    b
}

#[test]
fn idrp_rib_refresh_is_sixth_type() {
    let b = idrp_pdu(6, &[]);
    let v = parse_network(&b, Some(true)).unwrap();
    assert_eq!(v["type"], "RIB-REFRESH");
}

#[test]
fn idrp_open_body_fields_decode() {
    let body: &[u8] = &[0x01, 0x00, 0x5A, 0x04, 0x00, 0x03, 0x47, 0x00, 0x27];
    let v = parse_network(&idrp_pdu(1, body), Some(true)).unwrap();
    assert_eq!(v["type"], "OPEN");
    let o = &v["open"];
    assert_eq!(o["version"], 1);
    assert_eq!(o["hold_time_s"], 90);
    assert_eq!(o["max_pdu_size"], 1024);
    assert_eq!(o["src_rdi"], "470027");
}

#[test]
fn idrp_error_code_and_subcode_text() {
    let v = parse_network(&idrp_pdu(3, &[0x01, 0x02]), Some(true)).unwrap();
    assert_eq!(v["type"], "ERROR");
    assert_eq!(v["error_code"], 1);
    assert_eq!(v["error"], "Open PDU error");
    assert_eq!(v["error_subcode"], 2);
    assert_eq!(v["error_subcode_text"], "Bad max PDU size");
    let v = parse_network(&idrp_pdu(3, &[0x02, 0x06]), Some(true)).unwrap();
    assert_eq!(v["error"], "Update PDU error");
    assert_eq!(v["error_subcode_text"], "RD routing loop");
    let v = parse_network(&idrp_pdu(3, &[0x05, 0x02]), Some(true)).unwrap();
    assert_eq!(v["error"], "RIB Refresh PDU error");
    assert_eq!(v["error_subcode_text"], "Unsupported RIB-Atts");
}

#[test]
fn esis_options_decode() {
    let mut b = vec![0x82, 0x00, 0x01, 0x00, 0x04, 0x02, 0x58, 0x00, 0x00];
    b.push(3);
    b.extend([0x47, 0x00, 0x27]);
    b.extend([0xCF, 0x01, 0x06]);
    b.extend([0x88, 0x02, 0xAB, 0xCD]);
    let v = parse_network(&b, Some(true)).unwrap();
    assert_eq!(v["type"], "ISH");
    assert_eq!(v["addresses"][0], "470027");
    let opts = v["options"].as_array().unwrap();
    assert_eq!(opts.len(), 2);
    assert_eq!(opts[0]["type"], "priority");
    assert_eq!(opts[0]["type_code"], 0xCF);
    assert_eq!(opts[0]["value_hex"], "06");
    assert_eq!(opts[1]["type"], "atn-data-link-capabilities");
    assert_eq!(opts[1]["value_hex"], "abcd");
}

#[test]
fn esis_esh_options_after_address_list() {
    let mut b = vec![0x82, 0x00, 0x01, 0x00, 0x02, 0x02, 0x58, 0x00, 0x00];
    b.push(1);
    b.push(3);
    b.extend([0x47, 0x00, 0x27]);
    b.extend([0x81, 0x01, 0x0F]);
    b.extend([0xC5, 0x02, 0x00, 0x01]);
    let v = parse_network(&b, Some(true)).unwrap();
    assert_eq!(v["type"], "ESH");
    assert_eq!(v["addresses"][0], "470027");
    let opts = v["options"].as_array().unwrap();
    assert_eq!(opts[0]["type"], "mobile-subnetwork-capabilities");
    assert_eq!(opts[1]["type"], "security");
    assert_eq!(opts[1]["value_hex"], "0001");
}

#[test]
fn facilities_class_lengths() {
    let f = parse_facilities(&[0x01, 0xAA, 0x42, 0x01, 0x02, 0xC9, 0x02, 0xDE, 0xAD]);
    assert_eq!(f.len(), 3);
    assert_eq!(f[0]["code"], "0x01");
    assert_eq!(f[0]["params"], "aa");
    assert_eq!(f[1]["params"], "0102");
    assert_eq!(f[2]["code"], "0xc9");
    assert_eq!(f[2]["params"], "dead");
}

#[test]
fn x25_call_and_clear_parse() {
    let call = [0x10, 0x01, 0x0B, 0x00, 0x00, 0x81, 0x01];
    let c = parse_x25(&call).unwrap();
    assert_eq!(c.kind, "call-request");
    assert_eq!(c.payload, vec![0x81, 0x01]);
    let clear = [0x10, 0x01, 0x13, 0x05, 0x42];
    let c = parse_x25(&clear).unwrap();
    assert_eq!(c.kind, "clear-request");
    assert_eq!(c.cause, Some(5));
    assert_eq!(c.diagnostic, Some(0x42));
}

#[test]
fn x25_call_request_sndcf_compression() {
    let pkt = [
        0x10, 0x01, 0x0B, 0x00, 0x02, 0x01, 0x80, 0xC1, 0x04, 0x01, 0x00, 0x00, 0x70, 0x81,
    ];
    let p = parse_x25(&pkt).unwrap();
    assert_eq!(p.kind, "call-request");
    let s = p.sndcf.as_ref().unwrap();
    assert_eq!(s["version"], 1);
    assert_eq!(s["compression_options"], 0x70);
    assert_eq!(s["compression_algos"][0], "ACA");
    assert_eq!(s["compression_algos"][1], "DEFLATE");
    assert_eq!(s["maintenance"], true);
    assert_eq!(p.payload, vec![0x81]);
    let no_sndcf = [0x10, 0x01, 0x0B, 0x00, 0x00, 0x81, 0x01];
    let p = parse_x25(&no_sndcf).unwrap();
    assert!(p.sndcf.is_none());
    assert_eq!(p.payload, vec![0x81, 0x01]);
}

#[test]
fn x25_call_accept_single_compression_octet() {
    let pkt = [0x10, 0x01, 0x0F, 0x00, 0x00, 0x02, 0xAA];
    let p = parse_x25(&pkt).unwrap();
    assert_eq!(p.kind, "call-accepted");
    let s = p.sndcf.as_ref().unwrap();
    assert_eq!(s["compression_options"], 0x02);
    assert_eq!(s["compression_algos"][0], "LREF");
    assert_eq!(s["maintenance"], false);
    assert_eq!(p.payload, vec![0xAA]);
}

#[test]
fn x25_supervisory_parse() {
    let rr = [0x10, 0x01, 0b101_00001];
    let p = parse_x25(&rr).unwrap();
    assert_eq!(p.kind, "rr");
    assert_eq!(p.pr, Some(5));
}

#[test]
fn x25_restart_request_and_confirm() {
    let req = [0x10, 0x00, 0xFB, 0x07, 0x34];
    let p = parse_x25(&req).unwrap();
    assert_eq!(p.kind, "restart-request");
    assert_eq!(p.cause, Some(0x07));
    assert_eq!(p.cause_text, Some("Network operational"));
    assert_eq!(p.diagnostic, Some(0x34));
    assert_eq!(
        p.diagnostic_text,
        Some("Time expired for restart indication")
    );
    let conf = [0x10, 0x00, 0xFF];
    let p = parse_x25(&conf).unwrap();
    assert_eq!(p.kind, "restart-confirmation");
    assert_eq!(p.cause, None);
    assert_eq!(p.diagnostic, None);
}

#[test]
fn x25_clear_reset_cause_naming() {
    let clear = [0x10, 0x05, 0x13, 0x01, 0x00];
    let p = parse_x25(&clear).unwrap();
    assert_eq!(p.kind, "clear-request");
    assert_eq!(p.cause_text, Some("Number busy"));
    assert_eq!(p.diagnostic_text, Some("Cleared by system management"));
    let reset = [0x10, 0x05, 0x1B, 0x01, 0x26];
    let p = parse_x25(&reset).unwrap();
    assert_eq!(p.kind, "reset-request");
    assert_eq!(p.cause, Some(0x01));
    assert_eq!(p.cause_text, Some("Out of order"));
    assert_eq!(p.diagnostic_text, Some("Packet too short"));
}

#[test]
fn x25_cause_high_bit_masked() {
    let clear = [0x10, 0x05, 0x13, 0x85, 0x00];
    let p = parse_x25(&clear).unwrap();
    assert_eq!(p.cause, Some(0));
    assert_eq!(p.cause_text, Some("DTE originated"));
}

#[test]
fn x25_diagnostic_packet_names_code() {
    let diag = [0x10, 0x00, 0xF1, 0x88];
    let p = parse_x25(&diag).unwrap();
    assert_eq!(p.kind, "diagnostic");
    assert_eq!(p.diagnostic, Some(0x88));
    assert_eq!(p.diagnostic_text, Some("LREF compression not supported"));
}

#[test]
fn clnp_dt_with_cotp_parses() {
    let mut b = vec![0x81, 15, 1, 0x3F, 0x1C, 0x00, 0x14, 0x00, 0x00];
    b.extend_from_slice(&[2, 0x47, 0x01]);
    b.extend_from_slice(&[2, 0x47, 0x02]);
    b.extend_from_slice(&[0x04, 0xF0, 0x00, 0x01, 0x80, b'H', b'I']);
    let v = parse_network(&b, Some(true)).unwrap();
    assert_eq!(v["protocol"], "CLNP");
    assert_eq!(v["type"], "DT");
    assert_eq!(v["dst_nsap"], "4701");
    assert_eq!(v["src_nsap"], "4702");
    assert_eq!(v["cotp"]["tpdu"], "DT");
    assert_eq!(v["cotp"]["dst_ref"], 1);
    assert_eq!(v["cotp"]["eot"], true);
    assert_eq!(v["cotp"]["tpdu_seq"], 0);
    assert_eq!(v["cotp"]["user_data_len"], 2);
}

#[test]
fn esis_and_compressed_labeled() {
    let v = parse_network(&[0x82, 0, 0], Some(true)).unwrap();
    assert_eq!(v["protocol"], "ES-IS");
    let v = parse_network(&[0x05, 0, 0], Some(true)).unwrap();
    assert_eq!(v["compressed"], true);
    assert_eq!(v["err"], true);
    let v = parse_network(&[0xC5, 0, 0], None).unwrap();
    assert_eq!(v["protocol"], "unknown");
}

#[test]
fn cotp_cr_with_tpdu_size_and_atn_checksum() {
    let b = [
        0x0D, 0xE0, 0x00, 0x05, 0x12, 0x34, 0x40, 0xC0, 0x01, 0x0A, 0x08, 0x02, 0x12, 0x34,
    ];
    let v = parse_cotp(&b, Some(true)).unwrap();
    assert_eq!(v["tpdu"], "CR");
    assert_eq!(v["dst_ref"], 5);
    assert_eq!(v["src_ref"], 0x1234);
    assert_eq!(v["class"], 4);
    let params = v["params"].as_array().unwrap();
    assert_eq!(params[0]["name"], "tpdu_size");
    assert_eq!(params[0]["tpdu_size"], 1024);
    assert_eq!(params[1]["name"], "atn_checksum");
    assert_eq!(params[1]["value_hex"], "1234");
}

#[test]
fn cotp_cc_decodes_class_and_refs() {
    let b = [0x06, 0xD0, 0x12, 0x34, 0x00, 0x07, 0x40];
    let v = parse_cotp(&b, Some(true)).unwrap();
    assert_eq!(v["tpdu"], "CC");
    assert_eq!(v["dst_ref"], 0x1234);
    assert_eq!(v["src_ref"], 7);
    assert_eq!(v["class"], 4);
    assert_eq!(v["options"], 0);
}

#[test]
fn cotp_dr_disconnect_reason_named() {
    let b = [0x06, 0x80, 0x00, 0x09, 0x12, 0x34, 128];
    let v = parse_cotp(&b, Some(true)).unwrap();
    assert_eq!(v["tpdu"], "DR");
    assert_eq!(v["dst_ref"], 9);
    assert_eq!(v["src_ref"], 0x1234);
    assert_eq!(v["reason"], 128);
    assert_eq!(v["reason_text"], "Normal disconnect");
}

#[test]
fn cotp_dc_decodes_refs() {
    let b = [0x05, 0xC0, 0x00, 0x09, 0x12, 0x34];
    let v = parse_cotp(&b, Some(true)).unwrap();
    assert_eq!(v["tpdu"], "DC");
    assert_eq!(v["dst_ref"], 9);
    assert_eq!(v["src_ref"], 0x1234);
}

#[test]
fn cotp_er_reject_cause_named() {
    let b = [0x04, 0x70, 0x00, 0x09, 0x02];
    let v = parse_cotp(&b, Some(true)).unwrap();
    assert_eq!(v["tpdu"], "ER");
    assert_eq!(v["dst_ref"], 9);
    assert_eq!(v["reject_cause"], 2);
    assert_eq!(v["reject_cause_text"], "Invalid TPDU type");
}

#[test]
fn cotp_ed_normal_format() {
    let b = [0x04, 0x10, 0x00, 0x03, 0x85, 0xAB, 0xCD];
    let v = parse_cotp(&b, Some(true)).unwrap();
    assert_eq!(v["tpdu"], "ED");
    assert_eq!(v["dst_ref"], 3);
    assert_eq!(v["eot"], true);
    assert_eq!(v["tpdu_seq"], 5);
    assert_eq!(v["user_data_len"], 2);
}

#[test]
fn cotp_dt_extended_seq() {
    let b = [0x07, 0xF0, 0x00, 0x02, 0x80, 0x00, 0x00, 0xAA, b'X'];
    let v = parse_cotp(&b, Some(true)).unwrap();
    assert_eq!(v["tpdu"], "DT");
    assert_eq!(v["extended"], true);
    assert_eq!(v["eot"], true);
    assert_eq!(v["tpdu_seq"], 0xAA);
    assert_eq!(v["user_data_len"], 1);
    assert_eq!(v["roa"], false);
}

#[test]
fn cotp_ak_normal_credit_in_nibble() {
    let b = [0x04, 0x65, 0x00, 0x01, 0x03];
    let v = parse_cotp(&b, Some(true)).unwrap();
    assert_eq!(v["tpdu"], "AK");
    assert_eq!(v["dst_ref"], 1);
    assert_eq!(v["credit"], 5);
    assert_eq!(v["tpdu_seq"], 3);
}

#[test]
fn cotp_ak_extended_credit_field() {
    let b = [0x09, 0x60, 0x00, 0x01, 0x00, 0x00, 0x00, 0x07, 0x00, 0x0A];
    let v = parse_cotp(&b, Some(true)).unwrap();
    assert_eq!(v["tpdu"], "AK");
    assert_eq!(v["extended"], true);
    assert_eq!(v["tpdu_seq"], 7);
    assert_eq!(v["credit"], 10);
}

#[test]
fn cotp_ea_and_rj() {
    let ea = [0x04, 0x20, 0x00, 0x02, 0x09];
    let v = parse_cotp(&ea, Some(true)).unwrap();
    assert_eq!(v["tpdu"], "EA");
    assert_eq!(v["tpdu_seq"], 9);
    let rj = [0x04, 0x52, 0x00, 0x02, 0x06];
    let v = parse_cotp(&rj, Some(true)).unwrap();
    assert_eq!(v["tpdu"], "RJ");
    assert_eq!(v["credit"], 2);
    assert_eq!(v["tpdu_seq"], 6);
}

fn sec_tagset(name: u8, value: &[u8]) -> Vec<u8> {
    let mut v = vec![1u8, name, value.len() as u8];
    v.extend_from_slice(value);
    v
}

fn clnp_security_option(srid: &[u8], tagsets: &[u8]) -> Vec<u8> {
    let mut label = vec![srid.len() as u8];
    label.extend_from_slice(srid);
    label.push(tagsets.len() as u8);
    label.extend_from_slice(tagsets);
    let mut val = vec![0xC0u8];
    val.extend_from_slice(&label);
    let mut opt = vec![0xC5u8, val.len() as u8];
    opt.extend_from_slice(&val);
    opt
}

fn clnp_with_options(opts: &[u8]) -> Vec<u8> {
    let hdr_len = 15 + opts.len();
    let mut b = vec![0x81, hdr_len as u8, 1, 0x3F, 0x1C, 0x00, 0x00, 0x00, 0x00];
    b.extend_from_slice(&[2, 0x47, 0x01]);
    b.extend_from_slice(&[2, 0x47, 0x02]);
    b.extend_from_slice(opts);
    b
}

#[test]
fn clnp_security_label_traffic_type_and_class() {
    let mut tagsets = sec_tagset(0x0F, &[0x00]);
    tagsets.extend(sec_tagset(0x03, &[0x02]));
    let opt = clnp_security_option(&[0x47, 0x00, 0x27], &tagsets);
    let v = parse_network(&clnp_with_options(&opt), Some(true)).unwrap();
    assert_eq!(v["protocol"], "CLNP");
    let opts = v["options"].as_array().unwrap();
    assert_eq!(opts[0]["name"], "security");
    assert_eq!(opts[0]["security_format"], "globally-unique");
    let label = &opts[0]["security_label"];
    assert_eq!(label["reg_id"], "470027");
    let info = label["sec_info"].as_array().unwrap();
    assert_eq!(info[0]["kind"], "traffic_type");
    assert_eq!(info[0]["traffic_type"], "ATN operational");
    assert_eq!(info[0]["category"], "ATSC");
    assert_eq!(info[0]["route_policy"], 0);
    assert_eq!(info[1]["kind"], "security_classification");
    assert_eq!(info[1]["class_id"], 2);
    assert_eq!(info[1]["class_name"], "restricted");
}

#[test]
fn clnp_security_label_subnet_and_atsc_classes() {
    let mut tagsets = sec_tagset(0x05, &[0x02, 0x03]);
    tagsets.extend(sec_tagset(0x06, &[0x07]));
    let opt = clnp_security_option(&[0xAB], &tagsets);
    let v = parse_network(&clnp_with_options(&opt), Some(true)).unwrap();
    let info = &v["options"][0]["security_label"]["sec_info"];
    assert_eq!(info[0]["kind"], "subnet_type");
    assert_eq!(info[0]["subnet_id"], 2);
    assert_eq!(info[0]["subnet_name"], "VDL");
    assert_eq!(info[0]["permitted_traffic_types"][0], "ATS");
    assert_eq!(info[0]["permitted_traffic_types"][1], "AOC");
    assert_eq!(info[1]["kind"], "supported_atsc_classes");
    assert_eq!(info[1]["classes"][0], "A");
    assert_eq!(info[1]["classes"][1], "B");
    assert_eq!(info[1]["classes"][2], "C");
}

#[test]
fn clnp_priority_option_decodes() {
    let opts = [0xCD, 0x01, 0x06, 0xCC, 0x02, 0x00, 0x00];
    let v = parse_network(&clnp_with_options(&opts), Some(true)).unwrap();
    let opts = v["options"].as_array().unwrap();
    assert_eq!(opts[0]["name"], "priority");
    assert_eq!(opts[0]["priority"], 6);
    assert_eq!(opts[1]["name"], "padding");
}

#[test]
fn cotp_dt_with_inactivity_and_priority_params() {
    let b = [
        0x11, 0xF0, 0x00, 0x02, 0x00, 0x00, 0x00, 0x01, 0x87, 0x02, 0x00, 0x06, 0xF2, 0x04, 0x00,
        0x00, 0x75, 0x30, 0x42,
    ];
    let v = parse_cotp(&b, Some(true)).unwrap();
    assert_eq!(v["tpdu"], "DT");
    assert_eq!(v["extended"], true);
    assert_eq!(v["tpdu_seq"], 1);
    let params = v["params"].as_array().unwrap();
    assert_eq!(params[0]["name"], "priority");
    assert_eq!(params[0]["value"], 6);
    assert_eq!(params[1]["name"], "inactivity_timer_ms");
    assert_eq!(params[1]["value"], 30000);
    assert_eq!(v["user_data_len"], 1);
}

fn clnp_segment_pdu(
    pdu_id: u16,
    seg_offset: u16,
    total_len: u16,
    more: bool,
    data: &[u8],
) -> Vec<u8> {
    let hdr_len = 21u8;
    let mut flags = 0x1C | 0x80;
    if more {
        flags |= 0x40;
    }
    let seg_len = u16::from(hdr_len) + data.len() as u16;
    let mut b = vec![
        0x81,
        hdr_len,
        0x01,
        0x3F,
        flags,
        (seg_len >> 8) as u8,
        seg_len as u8,
        0x00,
        0x00,
    ];
    b.extend_from_slice(&[2, 0x47, 0x01]);
    b.extend_from_slice(&[2, 0x47, 0x02]);
    b.extend_from_slice(&pdu_id.to_be_bytes());
    b.extend_from_slice(&seg_offset.to_be_bytes());
    b.extend_from_slice(&total_len.to_be_bytes());
    b.extend_from_slice(data);
    b
}

#[test]
fn clnp_segment_fields_parse() {
    let pdu = clnp_segment_pdu(0x1234, 0, 100, true, &[0xAA, 0xBB]);
    let v = parse_network(&pdu, Some(true)).unwrap();
    assert_eq!(v["protocol"], "CLNP");
    assert_eq!(v["type"], "DT");
    assert_eq!(v["more_segments"], true);
    assert_eq!(v["error_report"], false);
    assert_eq!(v["segmented"], true);
    assert_eq!(v["pdu_id"], 0x1234);
    assert_eq!(v["segment_offset"], 0);
    assert_eq!(v["total_len"], 100);
    let frag2 = clnp_segment_pdu(0x1234, 2, 100, false, &[0xCC]);
    let v2 = parse_network(&frag2, Some(true)).unwrap();
    assert!(v2.get("cotp").is_none());
    assert_eq!(v2["segment_offset"], 2);
}

#[test]
fn a_retransmitted_clnp_segment_never_completes_the_pdu() {
    let total_len = 21 + 8u16;
    let first = clnp_segment_pdu(0x7777, 0, total_len, true, &[1, 2, 3, 4]);
    let mut r = ClnpReassembler::new();
    assert_eq!(r.push(&first, 0.0), None);
    assert_eq!(
        r.push(&first, 1.0),
        None,
        "a repeat must not satisfy the total"
    );
    let tail = clnp_segment_pdu(0x7777, 4, total_len, false, &[5, 6, 7, 8]);
    let full = r.push(&tail, 2.0).expect("reassembled PDU");
    assert_eq!(&full[21..], &[1, 2, 3, 4, 5, 6, 7, 8]);
}

#[test]
fn a_clnp_hole_keeps_the_pdu_pending() {
    let total_len = 21 + 12u16;
    let mut r = ClnpReassembler::new();
    let head = clnp_segment_pdu(0x7778, 0, total_len, true, &[1, 2, 3, 4]);
    let tail = clnp_segment_pdu(0x7778, 8, total_len, false, &[9, 10, 11, 12]);
    assert_eq!(r.push(&head, 0.0), None);
    assert_eq!(r.push(&tail, 1.0), None);
    let middle = clnp_segment_pdu(0x7778, 4, total_len, true, &[5, 6, 7, 8]);
    let full = r.push(&middle, 2.0).expect("reassembled PDU");
    assert_eq!(&full[21..], &(1..=12).collect::<Vec<u8>>()[..]);
}

#[test]
fn a_small_clnp_segment_never_reserves_the_whole_declared_pdu() {
    let mut r = ClnpReassembler::new();
    let tiny = clnp_segment_pdu(0x7779, 0, u16::MAX, true, &[0xAA; 20]);
    assert_eq!(r.push(&tiny, 0.0), None);
    let key = ClnpKey {
        src: vec![0x47, 0x02],
        dst: vec![0x47, 0x01],
        pdu_id: 0x7779,
    };
    let held = r.pending.peek(&key, 0.0).map_or(0, |p| p.data.capacity());
    assert!(held > 0, "the segment waits");
    assert!(held < 1_024, "{held} bytes held for a 20 byte segment");
}

#[test]
fn clnp_pending_assemblies_are_capped() {
    let mut r = ClnpReassembler::new();
    for pdu_id in 0..200u16 {
        let seg = clnp_segment_pdu(pdu_id, 0, 21 + 64, true, &[0x5A; 16]);
        assert_eq!(r.push(&seg, 0.0), None);
    }
    assert!(
        r.pending.len() <= MAX_PENDING_ASSEMBLIES,
        "{}",
        r.pending.len()
    );
    assert_eq!(
        r.lost.rejected(),
        200 - MAX_PENDING_ASSEMBLIES as u32,
        "every assembly pushed out is booked"
    );
}

#[test]
fn clnp_reassembles_two_segments_into_cotp() {
    let cotp: [u8; 7] = [0x04, 0xF0, 0x00, 0x01, 0x80, b'H', b'I'];
    let total_len = 21 + cotp.len() as u16;
    let seg1 = clnp_segment_pdu(0x55AA, 0, total_len, true, &cotp[0..4]);
    let seg2 = clnp_segment_pdu(0x55AA, 4, total_len, false, &cotp[4..7]);

    let mut r = ClnpReassembler::new();
    assert_eq!(r.push(&seg1, 0.0), None);
    let full = r.push(&seg2, 1.0).expect("reassembled PDU");
    assert_eq!(full[4] & 0x40, 0);
    let v = parse_network(&full, Some(true)).unwrap();
    assert_eq!(v["protocol"], "CLNP");
    assert_eq!(v["cotp"]["tpdu"], "DT");
    assert_eq!(v["cotp"]["dst_ref"], 1);
    assert_eq!(v["cotp"]["eot"], true);
    assert_eq!(v["cotp"]["user_data_len"], 2);
}

#[test]
fn clnp_reassembles_out_of_order() {
    let payload: Vec<u8> = (0..10u8).collect();
    let total_len = 21 + payload.len() as u16;
    let seg1 = clnp_segment_pdu(0x0001, 0, total_len, true, &payload[0..6]);
    let seg2 = clnp_segment_pdu(0x0001, 6, total_len, false, &payload[6..10]);
    let mut r = ClnpReassembler::new();
    assert_eq!(r.push(&seg2, 0.0), None);
    let full = r.push(&seg1, 1.0).expect("reassembled");
    assert_eq!(&full[21..], &payload[..]);
}

#[test]
fn clnp_unsegmented_passes_through() {
    let mut b = vec![0x81, 15, 1, 0x3F, 0x1C, 0x00, 0x14, 0x00, 0x00];
    b.extend_from_slice(&[2, 0x47, 0x01]);
    b.extend_from_slice(&[2, 0x47, 0x02]);
    let mut r = ClnpReassembler::new();
    assert_eq!(r.push(&b, 0.0), Some(b.clone()));
}

fn cotp_dt(dst_ref: u16, eot: bool, seq: u8, user: &[u8]) -> Vec<u8> {
    let mut b = vec![0x04, 0xF0];
    b.extend_from_slice(&dst_ref.to_be_bytes());
    b.push(if eot { 0x80 } else { 0x00 } | (seq & 0x7F));
    b.extend_from_slice(user);
    b
}

#[test]
fn cotp_dt_segment_extracts_fields() {
    let dt = cotp_dt(0x1234, false, 3, &[0xAA, 0xBB]);
    let (dst, eot, seq, user) = cotp_dt_segment(&dt).unwrap();
    assert_eq!(dst, 0x1234);
    assert!(!eot);
    assert_eq!(seq, 3);
    assert_eq!(user, vec![0xAA, 0xBB]);
    let cc = [0x06, 0xD0, 0x12, 0x34, 0x00, 0x07, 0x40];
    assert!(cotp_dt_segment(&cc).is_none());
}

#[test]
fn a_lone_eot_dt_is_whole_whatever_its_number() {
    let mut r = CotpReassembler::new();
    let dt = cotp_dt(0x0009, true, 0, &[1, 2, 3]);
    assert_eq!(r.push(("A", "B"), &dt, 0.0), Some(CotpPush::Whole));
    let dt = cotp_dt(0x0009, true, 57, &[4]);
    assert_eq!(r.push(("A", "B"), &dt, 1.0), Some(CotpPush::Whole));
}

#[test]
fn cotp_reassembles_three_dt_segments() {
    let s0 = cotp_dt(0x0042, false, 0, &[0xAA, 0xBB]);
    let s1 = cotp_dt(0x0042, false, 1, &[0xCC]);
    let s2 = cotp_dt(0x0042, true, 2, &[0xDD, 0xEE]);
    let mut r = CotpReassembler::new();
    assert_eq!(r.push(("A", "B"), &s0, 0.0), Some(CotpPush::Pending));
    assert_eq!(r.push(("C", "B"), &s1, 0.5), Some(CotpPush::Pending));
    assert_eq!(r.push(("A", "B"), &s1, 1.0), Some(CotpPush::Pending));
    assert_eq!(
        r.push(("A", "B"), &s2, 2.0),
        Some(CotpPush::Reassembled(vec![0xAA, 0xBB, 0xCC, 0xDD, 0xEE]))
    );
}

#[test]
fn an_out_of_sequence_eot_dt_stands_alone_and_the_fragment_is_lost() {
    let s0 = cotp_dt(0x0001, false, 0, &[0x11]);
    let s2 = cotp_dt(0x0001, true, 2, &[0x22]);
    let mut r = CotpReassembler::new();
    assert_eq!(r.push(("A", "B"), &s0, 0.0), Some(CotpPush::Pending));
    assert_eq!(r.push(("A", "B"), &s2, 1.0), Some(CotpPush::Whole));
    assert_eq!(r.lost.rejected(), 1);
}

#[test]
fn a_tsdu_may_start_at_any_number_and_wraps() {
    let mut r = CotpReassembler::new();
    let a = cotp_dt(0x0001, false, 127, &[1]);
    let b = cotp_dt(0x0001, true, 0, &[2]);
    assert_eq!(r.push(("A", "B"), &a, 2.0), Some(CotpPush::Pending));
    assert_eq!(
        r.push(("A", "B"), &b, 3.0),
        Some(CotpPush::Reassembled(vec![1, 2]))
    );
}

#[test]
fn cotp_segments_from_two_links_on_one_reference_stay_apart() {
    let mut r = CotpReassembler::new();
    let first = |byte: u8| cotp_dt(0x0001, false, 0, &[byte]);
    let last = |byte: u8| cotp_dt(0x0001, true, 1, &[byte]);
    assert_eq!(
        r.push(("A", "G"), &first(0xA1), 0.0),
        Some(CotpPush::Pending)
    );
    assert_eq!(
        r.push(("B", "G"), &first(0xB1), 0.5),
        Some(CotpPush::Pending)
    );
    assert_eq!(
        r.push(("A", "G"), &last(0xA2), 1.0),
        Some(CotpPush::Reassembled(vec![0xA1, 0xA2]))
    );
    assert_eq!(
        r.push(("B", "G"), &last(0xB2), 1.5),
        Some(CotpPush::Reassembled(vec![0xB1, 0xB2]))
    );
}

#[test]
fn a_fragment_holds_its_octets_until_the_rest_comes() {
    let v = parse_cotp(&cotp_dt(0x0001, false, 0, &[0xAB, 0xCD]), Some(true)).unwrap();
    assert_eq!(v["tsdu_segment"], true);
    assert_eq!(v["user_data_hex"], "abcd");
}

#[test]
fn a_one_octet_dr_names_the_session_disconnect_reason() {
    let dr = [0x06, 0x80, 0x00, 0x01, 0x00, 0x02, 0x00, 0x01];
    let v = parse_cotp(&dr, None).unwrap();
    assert_eq!(
        v["session_disconnect_reason"],
        "OK, transport connection not reused"
    );
}

#[test]
fn an_sndcf_error_report_names_its_error() {
    let v = parse_network(&[0xE0, 0x02, 0x41], Some(true)).unwrap();
    assert_eq!(v["protocol"], "SNDCF error report");
    assert_eq!(v["error_text"], "Directory entry exists");
    assert_eq!(v["local_ref"], 0x41);
    assert_eq!(parse_network(&[0xE0], None).unwrap()["err"], true);
}

#[test]
fn a_full_clnp_header_shows_its_flags() {
    let mut b = vec![0x81, 15, 1, 0x3F, 0x1C, 0x00, 0x14, 0x00, 0x00];
    b.extend_from_slice(&[2, 0x47, 0x01, 2, 0x47, 0x02]);
    let v = parse_network(&b, None).unwrap();
    assert_eq!(v["pdu_type"], 0x1C);
    assert_eq!(
        (v["sp"].clone(), v["ms"].clone(), v["er"].clone()),
        (json!(false), json!(false), json!(false))
    );
}

#[test]
fn clnp_cotp_tpdu_extracts_data_part() {
    let mut b = vec![0x81, 15, 1, 0x3F, 0x1C, 0x00, 0x14, 0x00, 0x00];
    b.extend_from_slice(&[2, 0x47, 0x01]);
    b.extend_from_slice(&[2, 0x47, 0x02]);
    let dt = cotp_dt(0x0005, true, 0, b"HI");
    b.extend_from_slice(&dt);
    assert_eq!(clnp_cotp_tpdu(&b), Some(&dt[..]));
}
