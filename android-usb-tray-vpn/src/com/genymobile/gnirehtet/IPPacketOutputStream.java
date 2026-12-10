/*
 * Copyright (C) 2017 Genymobile
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 *
 * Android USB Tray changes: validate IPv4 framing and optionally reassemble IPv6 packets.
 */

package com.genymobile.gnirehtet;

import java.io.IOException;
import java.io.OutputStream;
import java.nio.ByteBuffer;

/**
 * Wrapper for writing one IP packet at a time to an {@link OutputStream}.
 */
@SuppressWarnings("checkstyle:MagicNumber")
public class IPPacketOutputStream extends OutputStream {

    private static final int IPV6_HEADER_LENGTH = 40;
    private static final int MAX_IP_PACKET_LENGTH = IPV6_HEADER_LENGTH + 0xffff;

    private final OutputStream target;
    private final boolean ipv6;
    // must always accept 1 full packet + any partial packet
    private final ByteBuffer buffer = ByteBuffer.allocate(2 * MAX_IP_PACKET_LENGTH);

    public IPPacketOutputStream(OutputStream target, boolean ipv6) {
        this.target = target;
        this.ipv6 = ipv6;
    }

    @Override
    public void close() throws IOException {
        target.close();
    }

    @Override
    public void flush() throws IOException {
        target.flush();
    }

    @Override
    public void write(byte[] b, int off, int len) throws IOException {
        if (len > MAX_IP_PACKET_LENGTH) {
            throw new IOException("IPPacketOutputStream does not support writing more than one packet at a time");
        }
        // by design, the buffer must always have enough space for one packet
        if (len > buffer.remaining()) {
            throw new IOException("IP packet buffer is unexpectedly full");
        }
        buffer.put(b, off, len);
        buffer.flip();
        sink();
        buffer.compact();
    }

    @Override
    public void write(int b) throws IOException {
        if (!buffer.hasRemaining()) {
            throw new IOException("IPPacketOutputStream buffer is full");
        }
        buffer.put((byte) b);
        buffer.flip();
        sink();
        buffer.compact();
    }

    private void sink() throws IOException {
        // sink all packets
        while (sinkPacket()) {
            // continue
        }
    }

    private boolean sinkPacket() throws IOException {
        int version = readPacketVersion(buffer);
        if (version == -1) {
            // no packet at all
            return false;
        }
        int position = buffer.position();
        int packetLength;
        if (version == 4) {
            packetLength = readPacketLength(buffer);
            if (packetLength == -1) {
                return false;
            }
            int headerLength = (buffer.get(position) & 0x0f) * 4;
            if (headerLength < 20 || headerLength > packetLength) {
                throw new IOException("Invalid IPv4 header or packet length");
            }
        } else if (ipv6 && version == 6) {
            if (buffer.remaining() < IPV6_HEADER_LENGTH) {
                return false;
            }
            int payloadLength = Binary.unsigned(buffer.getShort(position + 4));
            if (payloadLength == 0 && buffer.get(position + 6) == 0) {
                // A Hop-by-Hop Jumbo Payload option makes the packet length ambiguous here.
                throw new IOException("IPv6 jumbograms are unsupported");
            }
            packetLength = IPV6_HEADER_LENGTH + payloadLength;
        } else {
            throw new IOException("Unsupported packet received, IP version is " + version);
        }
        if (packetLength > buffer.remaining()) {
            return false;
        }

        target.write(buffer.array(), buffer.arrayOffset() + position, packetLength);
        buffer.position(position + packetLength);
        return true;
    }

    /**
     * Read the packet IP version, assuming that an IP packets is stored at absolute position 0.
     *
     * @param buffer the buffer
     * @return the IP version, or {@code -1} if not available
     */
    public static int readPacketVersion(ByteBuffer buffer) {
        if (!buffer.hasRemaining()) {
            // buffer is empty
            return -1;
        }
        // version is stored in the 4 first bits
        byte versionAndIHL = buffer.get(buffer.position());
        return (versionAndIHL & 0xf0) >> 4;
    }

    /**
     * Read the packet length, assuming thatan IP packet is stored at absolute position 0.
     *
     * @param buffer the buffer
     * @return the packet length, or {@code -1} if not available
     */
    public static int readPacketLength(ByteBuffer buffer) {
        if (buffer.limit() < buffer.position() + 4) {
            // buffer does not even contains the length field
            return -1;
        }
        // packet length is 16 bits starting at offset 2
        return Binary.unsigned(buffer.getShort(buffer.position() + 2));
    }
}
