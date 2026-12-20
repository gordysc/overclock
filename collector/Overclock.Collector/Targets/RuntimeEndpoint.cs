using System.Buffers.Binary;
using System.Net.Sockets;
using System.Runtime.InteropServices;
using System.Text;
using Overclock.Collector.Protocol;

namespace Overclock.Collector.Targets;

/// <summary>What the runtime says about itself. <paramref name="EntryAssembly"/> can be empty.</summary>
internal sealed record RuntimeInfo(string EntryAssembly, string Version, RuntimeCookie Cookie);

/// <summary>
/// Sends <c>ProcessInfo2</c> of the diagnostics IPC protocol, and no other command.
/// </summary>
/// <remarks>
/// <c>DiagnosticsClient</c> connects to the newest socket that has the PID in its name and does not check the owner.
/// It also converts the command line of the target to text. The format is in
/// https://github.com/dotnet/diagnostics/blob/main/documentation/design-docs/ipc-protocol.md
/// </remarks>
internal static class RuntimeEndpoint
{
    private const int HeaderBytes = 20;
    private const int SizeOffset = 14;
    private const int CommandSetOffset = 16;
    private const int CommandOffset = 17;

    private const byte ProcessCommandSet = 0x04;
    private const byte ProcessInfo2 = 0x04;
    private const byte ServerCommandSet = 0xFF;
    private const byte Ok = 0x00;
    private const byte Error = 0xFF;
    private const uint UnknownCommand = 0x80131385;

    private const string SupportedMajor = "11";
    private const int MaxVersionLength = 64;

    private static ReadOnlySpan<byte> Magic => "DOTNET_IPC_V1\0"u8;

    /// <summary>Asks the runtime behind <paramref name="path"/>, which must be the given process and user.</summary>
    /// <exception cref="RefusedException">There is no valid answer from that process.</exception>
    /// <exception cref="OperationCanceledException">The token ended the wait. The connection is closed.</exception>
    public static async Task<RuntimeInfo> AskAsync(
        string path, ProcessId pid, uint userId, CancellationToken cancellation)
    {
        using var socket = new Socket(AddressFamily.Unix, SocketType.Stream, ProtocolType.Unspecified);
        try
        {
            await socket.ConnectAsync(ToAddress(path), cancellation);
            CheckPeer(socket, pid, userId);

            using var stream = new NetworkStream(socket);
            await stream.WriteAsync(CreateRequest(), cancellation);
            return await ReadReplyAsync(stream, pid, cancellation);
        }
        catch (SocketException error)
        {
            throw new RefusedException(error.SocketErrorCode switch
            {
                SocketError.AccessDenied => Refusal.EndpointDenied,
                // The queue of the listener is full, so the runtime does not accept connections.
                SocketError.WouldBlock => Refusal.Silent,
                _ => Refusal.NoEndpoint,
            });
        }
        catch (IOException)
        {
            // The connection or the reply ended too early.
            throw new RefusedException(Refusal.BadReply);
        }
    }

    private static UnixDomainSocketEndPoint ToAddress(string path)
    {
        try
        {
            return new UnixDomainSocketEndPoint(path);
        }
        catch (ArgumentOutOfRangeException)
        {
            // The path is too long for a socket address. The runtime has the same limit.
            throw new RefusedException(Refusal.BadDirectory);
        }
    }

    /// <summary>Any user can create a file with the correct name in a shared directory.</summary>
    private static void CheckPeer(Socket socket, ProcessId pid, uint userId)
    {
        const int SolSocket = 1;
        const int SoPeerCred = 17;

        // struct ucred { pid_t pid; uid_t uid; gid_t gid; }
        Span<byte> credentials = stackalloc byte[12];
        var length = socket.GetRawSocketOption(SolSocket, SoPeerCred, credentials);
        if (length != credentials.Length
            || MemoryMarshal.Read<int>(credentials) != pid.Value
            || MemoryMarshal.Read<uint>(credentials[4..]) != userId)
        {
            throw new RefusedException(Refusal.ForeignEndpoint);
        }
    }

    private static byte[] CreateRequest()
    {
        var request = new byte[HeaderBytes];
        Magic.CopyTo(request);
        BinaryPrimitives.WriteUInt16LittleEndian(request.AsSpan(SizeOffset), HeaderBytes);
        request[CommandSetOffset] = ProcessCommandSet;
        request[CommandOffset] = ProcessInfo2;
        return request;
    }

    private static async Task<RuntimeInfo> ReadReplyAsync(
        Stream stream, ProcessId pid, CancellationToken cancellation)
    {
        var header = new byte[HeaderBytes];
        await stream.ReadExactlyAsync(header, cancellation);

        // The size has 16 bits, which bounds the allocation.
        var size = BinaryPrimitives.ReadUInt16LittleEndian(header.AsSpan(SizeOffset));
        if (!header.AsSpan().StartsWith(Magic) || size < HeaderBytes || header[CommandSetOffset] != ServerCommandSet)
        {
            throw new RefusedException(Refusal.BadReply);
        }

        var payload = new byte[size - HeaderBytes];
        try
        {
            await stream.ReadExactlyAsync(payload, cancellation);
            return header[CommandOffset] switch
            {
                Ok => ParseInfo(payload, pid),
                Error when payload.Length >= sizeof(uint)
                    && BinaryPrimitives.ReadUInt32LittleEndian(payload) == UnknownCommand
                    => throw new RefusedException(Refusal.Unsupported),
                _ => throw new RefusedException(Refusal.BadReply),
            };
        }
        finally
        {
            // The payload has the command line of the target.
            Array.Clear(payload);
        }
    }

    private static RuntimeInfo ParseInfo(ReadOnlySpan<byte> payload, ProcessId pid)
    {
        var processId = BinaryPrimitives.ReadUInt64LittleEndian(Take(ref payload, sizeof(ulong)));
        if (processId != (ulong)pid.Value)
        {
            throw new RefusedException(Refusal.BadReply);
        }

        var cookie = new RuntimeCookie(new Guid(Take(ref payload, 16)).ToString());
        _ = TakeString(ref payload); // The command line. It can have secrets, so it never becomes text.
        _ = TakeString(ref payload); // The operating system.
        _ = TakeString(ref payload); // The architecture.
        var entryAssembly = Encoding.Unicode.GetString(TakeString(ref payload)).TrimEnd('\0');
        var version = Encoding.Unicode.GetString(TakeString(ref payload)).TrimEnd('\0');
        return new RuntimeInfo(entryAssembly, CheckVersion(version), cookie);
    }

    /// <summary>Takes the bytes of a string: the number of UTF-16 units, and then the units.</summary>
    private static ReadOnlySpan<byte> TakeString(ref ReadOnlySpan<byte> payload)
        => Take(ref payload, BinaryPrimitives.ReadUInt32LittleEndian(Take(ref payload, sizeof(uint))) * 2L);

    private static ReadOnlySpan<byte> Take(ref ReadOnlySpan<byte> payload, long count)
    {
        if (count > payload.Length)
        {
            throw new RefusedException(Refusal.BadReply);
        }

        var taken = payload[..(int)count];
        payload = payload[(int)count..];
        return taken;
    }

    /// <summary>Returns a supported version without its build metadata.</summary>
    private static string CheckVersion(string version)
    {
        version = version.Split('+', 2)[0];
        return version.Length <= MaxVersionLength
            && version.All(character => char.IsAsciiLetterOrDigit(character) || character is '.' or '-')
            && version.Split('.', '-')[0] == SupportedMajor
                ? version
                : throw new RefusedException(Refusal.Unsupported);
    }
}
