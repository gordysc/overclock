using System.Buffers.Binary;
using System.Net.Sockets;
using System.Text;

namespace Overclock.Collector.Tests.Fixtures;

/// <summary>A diagnostics endpoint in the test process. The operating system reports the test as its owner.</summary>
internal sealed class FakeEndpoint : IDisposable
{
    public static readonly Guid Cookie = new("9b1deb4d-3b7d-4bad-9bdd-2b0d7b3dcb6d");

    private readonly DirectoryInfo directory = Directory.CreateTempSubdirectory("overclock-endpoint-");
    private readonly Socket listener = new(AddressFamily.Unix, SocketType.Stream, ProtocolType.Unspecified);

    public FakeEndpoint()
    {
        Path = System.IO.Path.Combine(directory.FullName, "socket");
        listener.Bind(new UnixDomainSocketEndPoint(Path));
        listener.Listen();
    }

    public string Path { get; }

    /// <summary>A client connected and <see cref="AcceptAsync"/> did not return it yet.</summary>
    public bool HasConnection => listener.Poll(0, SelectMode.SelectRead);

    public async Task<NetworkStream> AcceptAsync(CancellationToken cancellation)
        => new(await listener.AcceptAsync(cancellation), ownsSocket: true);

    /// <summary>Accepts one client, reads its request, sends the reply and waits until the client closes.</summary>
    /// <returns>The request.</returns>
    public async Task<byte[]> ServeAsync(byte[] reply, bool closeAfterReply, CancellationToken cancellation)
    {
        await using var client = await AcceptAsync(cancellation);
        var request = new byte[20];
        await client.ReadExactlyAsync(request, cancellation);
        await client.WriteAsync(reply, cancellation);
        if (closeAfterReply)
        {
            client.Socket.Shutdown(SocketShutdown.Send);
        }

        await WaitForCloseAsync(client, cancellation);
        return request;
    }

    /// <summary>Reads until the client closes the connection. A further byte is an error.</summary>
    public static async Task WaitForCloseAsync(NetworkStream client, CancellationToken cancellation)
    {
        try
        {
            if (await client.ReadAsync(new byte[1], cancellation) != 0)
            {
                throw new InvalidOperationException("The client sent more than one request.");
            }
        }
        catch (IOException)
        {
            // A client that closes with unread data resets the connection.
        }
    }

    public static byte[] Reply(int pid, string assembly = "Shop.Api", string version = "11.0.1")
        => Frame(0x00,
        [
            .. BitConverter.GetBytes((ulong)pid), .. Cookie.ToByteArray(),
            .. Text("dotnet Shop.Api.dll --password hunter2"), .. Text("Linux"), .. Text("x64"),
            .. Text(assembly), .. Text(version),
        ]);

    public static byte[] Frame(byte command, byte[] payload)
    {
        var frame = new byte[20 + payload.Length];
        "DOTNET_IPC_V1\0"u8.CopyTo(frame);
        BinaryPrimitives.WriteUInt16LittleEndian(frame.AsSpan(14), (ushort)frame.Length);
        frame[16] = 0xFF;
        frame[17] = command;
        payload.CopyTo(frame, 20);
        return frame;
    }

    public void Dispose()
    {
        listener.Dispose();
        directory.Delete(recursive: true);
    }

    private static byte[] Text(string value)
        => [.. BitConverter.GetBytes(value.Length + 1), .. Encoding.Unicode.GetBytes(value + '\0')];
}
