using System.Security.Cryptography;
using SteamKit2;

foreach (var path in new[] { "../outside", "/absolute", @"C:\Steam\game.exe", "file:stream", @"\\server\share", "x/NUL.txt", "x/COM¹.ini", "x/.", "x//bad", "x/dir./game" })
    MustReject(() => SteamContentDownload.Normalize(path), "UnsafePaths");
if (SteamContentDownload.Normalize(@"media\tile.grf") != Path.Combine("media", "tile.grf"))
    throw new InvalidOperationException("A Steam manifest path did not normalize.");

var content = System.Text.Encoding.ASCII.GetBytes("abc");
var sha = SHA1.HashData(content);
var depot = new DepotManifest { Files = [] };
depot.Files.Add(new DepotManifest.FileData
{
    FileName = "dir/sample.dat",
    FileHash = sha,
    TotalSize = (ulong)content.Length,
    Chunks = [new DepotManifest.ChunkData(sha, 0x024a0126, 0, 3, 3)],
});
var plan = new SteamContentDownload.Plan(
    123, [1], [new SteamContentDownload.Depot(15, 9, 42, [], depot)]);
using var downloader = new SteamContentDownload(new SteamClient(), CancellationToken.None);

var conflict = new DepotManifest { Files = [new DepotManifest.FileData
{
    FileName = "DIR/sample.dat",
    FileHash = sha,
}] };
MustReject(() => downloader.Description(plan with
{
    Depots = [.. plan.Depots, new SteamContentDownload.Depot(16, 9, 43, [], conflict)],
}), "OverlappingDepots");

var fixture = Path.Combine(Path.GetTempPath(), $"relay-content-test-{Guid.NewGuid()}");
Directory.CreateDirectory(fixture);
File.WriteAllBytes(Path.Combine(fixture, ".download.lock"), []);
try
{
    // Simulate an interrupted transfer with a retained chunk. No network or account is used.
    var chunks = Path.Combine(fixture, "scratch", "chunks");
    Directory.CreateDirectory(chunks);
    var cached = Path.Combine(chunks, Convert.ToHexString(sha));
    File.WriteAllBytes(cached, content);
    var reports = new List<(long, long)>();
    var name = await downloader.Download(plan, fixture, null, (bytes, total) => reports.Add((bytes, total)));
    var installed = Path.Combine(fixture, name, "dir", "sample.dat");
    if (!File.ReadAllBytes(installed).AsSpan().SequenceEqual(content) || reports.Last() != (3, 3) || File.Exists(cached))
        throw new InvalidOperationException("The resumed local chunk was not verified and assembled.");

    var corrupt = plan with { Build = 124 };
    var incomplete = Path.Combine(fixture, "corrupt-transfer");
    Directory.CreateDirectory(Path.Combine(incomplete, "scratch", "chunks"));
    File.WriteAllBytes(Path.Combine(incomplete, ".download.lock"), []);
    var falseHash = (byte[])sha.Clone();
    falseHash[0] ^= 1;
    var corruptDepot = new DepotManifest { Files = [new DepotManifest.FileData
    {
        FileName = "sample.dat",
        FileHash = falseHash,
        TotalSize = (ulong)content.Length,
        Chunks = [new DepotManifest.ChunkData(sha, 0x024a0126, 0, 3, 3)],
    }] };
    corrupt = corrupt with { Depots = [new SteamContentDownload.Depot(15, 9, 43, [], corruptDepot)] };
    File.WriteAllBytes(Path.Combine(incomplete, "scratch", "chunks", Convert.ToHexString(sha)), content);
    try
    {
        await downloader.Download(corrupt, incomplete, null, (_, _) => {});
        throw new InvalidOperationException("An invalid whole-file hash was accepted.");
    }
    catch (ContentFailure failure) when (failure.Code == "Integrity")
    {
        if (Directory.EnumerateFiles(incomplete, "sample.dat", SearchOption.AllDirectories).Any())
            throw new InvalidOperationException("An invalid file was published.");
    }
}
finally
{
    Directory.Delete(fixture, recursive: true);
}
Console.WriteLine("Passed Steam manifest path, depot collision, retained chunk, and whole-file integrity regression tests.");

static void MustReject(Action action, string code)
{
    try
    {
        action();
        throw new InvalidOperationException($"Expected {code}.");
    }
    catch (ContentFailure failure) when (failure.Code == code) {}
}
