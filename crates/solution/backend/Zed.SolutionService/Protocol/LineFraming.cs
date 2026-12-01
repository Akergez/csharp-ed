using System.Buffers;
using System.Text;

namespace Zed.SolutionService.Protocol;

public sealed class MessageTooLargeException : Exception
{
    public MessageTooLargeException(int limit)
        : base($"Incoming message exceeded the {limit} byte limit.")
    {
    }
}

/// <summary>
/// Newline-delimited JSON framing. Reads UTF-8 lines without buffering an
/// unbounded amount of data: a single message is never allowed to exceed
/// <paramref name="maxBytes"/>.
/// </summary>
public static class LineFraming
{
    public const int DefaultMaxMessageBytes = 32 * 1024 * 1024;

    public static async IAsyncEnumerable<string> ReadLinesAsync(
        Stream input,
        int maxBytes,
        [System.Runtime.CompilerServices.EnumeratorCancellation] CancellationToken cancellationToken = default)
    {
        var buffer = ArrayPool<byte>.Shared.Rent(16 * 1024);
        var pending = new ArrayBufferWriter<byte>(1024);
        var decoder = new UTF8Encoding(encoderShouldEmitUTF8Identifier: false, throwOnInvalidBytes: true);
        try
        {
            while (true)
            {
                int read = await input.ReadAsync(buffer.AsMemory(), cancellationToken).ConfigureAwait(false);
                if (read == 0)
                {
                    if (pending.WrittenCount > 0)
                    {
                        yield return Decode(pending.WrittenSpan, decoder);
                    }

                    yield break;
                }

                int start = 0;
                for (int index = 0; index < read; index++)
                {
                    if (buffer[index] != (byte)'\n')
                    {
                        continue;
                    }

                    Append(pending, buffer.AsMemory(start, index - start), maxBytes);
                    var line = pending.WrittenSpan;
                    if (line.Length > 0 && line[^1] == (byte)'\r')
                    {
                        line = line[..^1];
                    }

                    var decoded = Decode(line, decoder);
                    pending.Clear();
                    if (decoded.Length == 0)
                    {
                        start = index + 1;
                        continue;
                    }

                    yield return decoded;
                    start = index + 1;
                }

                Append(pending, buffer.AsMemory(start, read - start), maxBytes);
            }
        }
        finally
        {
            ArrayPool<byte>.Shared.Return(buffer);
        }
    }

    private static void Append(
        ArrayBufferWriter<byte> destination,
        ReadOnlyMemory<byte> chunk,
        int maxBytes)
    {
        if (destination.WrittenCount + chunk.Length > maxBytes)
        {
            throw new MessageTooLargeException(maxBytes);
        }

        destination.Write(chunk.Span);
    }

    private static string Decode(ReadOnlySpan<byte> bytes, UTF8Encoding decoder)
    {
        try
        {
            return decoder.GetString(bytes);
        }
        catch (DecoderFallbackException)
        {
            throw new RpcException(ErrorCodes.ParseError, "Message is not valid UTF-8.");
        }
    }
}
