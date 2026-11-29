use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket},
    time::Duration,
};

use socket2::{Domain, Protocol, Socket, Type};

use crate::DeviceError;

pub const RECV_SLICE: Duration = Duration::from_millis(20);
const RECEIVE_BUFFERS: [usize; 4] = [8 << 20, 4 << 20, 2 << 20, 1 << 20];

#[expect(clippy::needless_pass_by_value, reason = "used as a map_err fn")]
fn io_error(e: io::Error) -> DeviceError {
    DeviceError::Io(e.to_string())
}

fn datagram_socket(ipv4: bool) -> Result<Socket, DeviceError> {
    let domain = if ipv4 { Domain::IPV4 } else { Domain::IPV6 };
    let socket = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP)).map_err(io_error)?;
    if !RECEIVE_BUFFERS
        .iter()
        .any(|size| socket.set_recv_buffer_size(*size).is_ok())
    {
        tracing::warn!("UDP receiver keeps the system's small receive buffer; expect drops");
    }
    Ok(socket)
}

fn sliced(socket: Socket) -> Result<UdpSocket, DeviceError> {
    let socket: UdpSocket = socket.into();
    socket
        .set_read_timeout(Some(RECV_SLICE))
        .map_err(io_error)?;
    Ok(socket)
}

pub fn udp_receiver(local: IpAddr) -> Result<UdpSocket, DeviceError> {
    let socket = datagram_socket(local.is_ipv4())?;
    socket
        .bind(&SocketAddr::new(local, 0).into())
        .map_err(io_error)?;
    sliced(socket)
}

/// A socket that hears what is sent to `at`: one address of this computer, every interface for
/// an unspecified one, or a multicast group, which is joined on every interface.
pub fn udp_listener(at: SocketAddr) -> Result<UdpSocket, DeviceError> {
    let socket = datagram_socket(at.is_ipv4())?;
    let refused = |e: io::Error| DeviceError::Io(format!("cannot listen on UDP {at}: {e}"));
    if !at.ip().is_multicast() {
        socket.bind(&at.into()).map_err(refused)?;
        return sliced(socket);
    }
    socket.set_reuse_address(true).map_err(refused)?;
    match at.ip() {
        IpAddr::V4(group) => {
            let any = SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), at.port());
            socket.bind(&any.into()).map_err(refused)?;
            socket
                .join_multicast_v4(&group, &Ipv4Addr::UNSPECIFIED)
                .map_err(refused)?;
        }
        IpAddr::V6(group) => {
            let any = SocketAddr::new(Ipv6Addr::UNSPECIFIED.into(), at.port());
            socket.bind(&any.into()).map_err(refused)?;
            socket.join_multicast_v6(&group, 0).map_err(refused)?;
        }
    }
    sliced(socket)
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    #[test]
    fn a_receiver_binds_an_ephemeral_port_and_waits_one_slice() {
        let socket = udp_receiver(IpAddr::V4(Ipv4Addr::LOCALHOST)).expect("binds");
        assert_ne!(socket.local_addr().expect("addr").port(), 0);
        assert_eq!(socket.read_timeout().expect("timeout"), Some(RECV_SLICE));
    }

    #[test]
    fn a_listener_hears_what_is_sent_to_its_port() {
        let listener = udp_listener(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 0)).expect("binds");
        let at = listener.local_addr().expect("addr");
        let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("sender");
        sender.send_to(b"iq", at).expect("sent");
        let mut heard = [0u8; 8];
        let (len, from) = listener.recv_from(&mut heard).expect("heard");
        assert_eq!(&heard[..len], b"iq");
        assert_eq!(from, sender.local_addr().expect("addr"));
    }

    #[test]
    fn a_port_another_socket_holds_is_refused_by_name() {
        let held = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("held");
        let at = held.local_addr().expect("addr");
        let refused = udp_listener(at).expect_err("taken");
        assert!(refused.to_string().contains(&at.to_string()), "{refused}");
    }
}
