import com.genymobile.gnirehtet.IPPacketOutputStream;

import java.io.IOException;
import java.io.OutputStream;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;

public final class IPPacketOutputStreamTest {
    private static final class PacketSink extends OutputStream {
        final List<byte[]> packets = new ArrayList<>();

        @Override
        public void write(int value) {
            throw new AssertionError("TUN must receive a full packet");
        }

        @Override
        public void write(byte[] packet, int offset, int length) {
            packets.add(Arrays.copyOfRange(packet, offset, offset + length));
        }
    }

    public static void main(String[] args) throws IOException {
        splitsMixedPacketStream();
        acceptsMaximumIpv6FrameAcrossReads();
        keepsIpv4OnlyAndRejectsMalformedFrames();
        System.out.println("IP packet framing tests passed");
    }

    private static void splitsMixedPacketStream() throws IOException {
        PacketSink sink = new PacketSink();
        IPPacketOutputStream stream = new IPPacketOutputStream(sink, true);
        byte[] v4 = ipv4Packet();
        byte[] v6 = ipv6Packet(16);
        stream.write(v4, 0, 3);
        expectPackets(sink);
        stream.write(join(Arrays.copyOfRange(v4, 3, v4.length), Arrays.copyOf(v6, 39)));
        expectPackets(sink, v4);
        stream.write(join(Arrays.copyOfRange(v6, 39, v6.length), v4));
        expectPackets(sink, v4, v6, v4);
    }

    private static void acceptsMaximumIpv6FrameAcrossReads() throws IOException {
        PacketSink sink = new PacketSink();
        IPPacketOutputStream stream = new IPPacketOutputStream(sink, true);
        byte[] v6 = ipv6Packet(0xffff);
        stream.write(v6, 0, 65536);
        expectPackets(sink);
        byte[] v4 = ipv4Packet();
        stream.write(join(Arrays.copyOfRange(v6, 65536, v6.length), v4));
        expectPackets(sink, v6, v4);
    }

    private static void keepsIpv4OnlyAndRejectsMalformedFrames() throws IOException {
        PacketSink sink = new PacketSink();
        new IPPacketOutputStream(sink, false).write(ipv4Packet());
        expectPackets(sink, ipv4Packet());
        expectRejected(ipv6Packet(8), false);
        expectRejected(new byte[]{(byte) 0xf0}, true);

        byte[] smallIpv4 = ipv4Packet();
        smallIpv4[3] = 19;
        expectRejected(smallIpv4, true);

        byte[] jumboHeader = ipv6Packet(0);
        jumboHeader[6] = 0;
        expectRejected(jumboHeader, true);
    }

    private static void expectRejected(byte[] packet, boolean ipv6) {
        PacketSink sink = new PacketSink();
        try {
            new IPPacketOutputStream(sink, ipv6).write(packet);
            throw new AssertionError("Expected framing error");
        } catch (IOException expected) {
            expectPackets(sink);
        }
    }

    private static byte[] ipv4Packet() {
        byte[] packet = new byte[29];
        packet[0] = 0x45;
        packet[3] = (byte) packet.length;
        return packet;
    }

    private static byte[] ipv6Packet(int payloadLength) {
        byte[] packet = new byte[40 + payloadLength];
        packet[0] = 0x60;
        packet[4] = (byte) (payloadLength >> 8);
        packet[5] = (byte) payloadLength;
        packet[6] = 17;
        return packet;
    }

    private static byte[] join(byte[] first, byte[] second) {
        byte[] result = Arrays.copyOf(first, first.length + second.length);
        System.arraycopy(second, 0, result, first.length, second.length);
        return result;
    }

    private static void expectPackets(PacketSink sink, byte[]... packets) {
        if (sink.packets.size() != packets.length) {
            throw new AssertionError("Unexpected number of TUN writes: " + sink.packets.size());
        }
        for (int i = 0; i < packets.length; i++) {
            if (!Arrays.equals(sink.packets.get(i), packets[i])) {
                throw new AssertionError("Packet mismatch at index " + i);
            }
        }
    }
}
