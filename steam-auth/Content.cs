// Game Relay is unofficial. Authorized use only. No piracy or DRM circumvention. See DISCLAIMER.md.
using System.Diagnostics;
using System.Globalization;
using System.Net;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using SteamKit2;
using SteamKit2.CDN;
using SteamKit2.Internal;

sealed class ContentFailure(string code) : Exception
{
    public string Code { get; } = code;
}

sealed class SteamContentDownload(SteamClient client, CancellationToken cancellation) : IDisposable
{
    private readonly SteamApps apps = client.GetHandler<SteamApps>()!;
    private readonly SteamContent content = client.GetHandler<SteamContent>()!;
    private readonly Client cdn = new(client);
    private readonly Dictionary<(uint, string), SteamContent.CDNAuthToken> cdnTokens = [];
    private Dictionary<uint, Endpoint[]> servers = [];
    private int preferredServer;

    private sealed record Endpoint(Server Address, string AuthHost);
    internal sealed record Depot(uint Id, uint AppId, ulong ManifestId, byte[] Key, DepotManifest Manifest);
    internal sealed record Plan(uint Build, List<uint> Packages, List<Depot> Depots);
    private sealed record Item(Depot Depot, DepotManifest.FileData File, string Name);

    internal async Task<Plan> Discover(uint appId, SteamApps.LicenseListCallback licenseList)
    {
        if (appId == 0 || licenseList.Result != EResult.OK)
            throw new ContentFailure("LicensesUnavailable");

        const ELicenseFlags rejected = ELicenseFlags.Expired | ELicenseFlags.Pending | ELicenseFlags.Borrowed |
            ELicenseFlags.CancelledByAdmin | ELicenseFlags.CancelledByUser | ELicenseFlags.CancelledByPartner |
            ELicenseFlags.CancelledByFriendlyFraudLock | ELicenseFlags.RegionRestrictionExpired |
            ELicenseFlags.NotActivated | ELicenseFlags.PendingRefund | ELicenseFlags.LowViolenceContent;
        var licenses = licenseList.LicenseList.Where(license => (license.LicenseFlags & rejected) == 0)
            .DistinctBy(license => license.PackageID).ToArray();
        var licensedDepots = new HashSet<uint>();
        var packages = new List<uint>();
        foreach (var batch in licenses.Chunk(100))
        {
            cancellation.ThrowIfCancellationRequested();
            var requests = batch.Select(license => new SteamApps.PICSRequest(license.PackageID, license.AccessToken));
            var response = await apps.PICSGetProductInfo([], requests).ToTask().WaitAsync(cancellation);
            if (!response.Complete || response.Failed)
                throw new ContentFailure("LicensesUnavailable");
            foreach (var package in (response.Results ?? throw new ContentFailure("LicensesUnavailable")).SelectMany(result => result.Packages.Values))
            {
                if (package.KeyValues["appids"].Children.Any(value => value.AsUnsignedInteger() == appId))
                    packages.Add(package.ID);
                licensedDepots.UnionWith(package.KeyValues["appids"].Children.Select(value => value.AsUnsignedInteger()));
                licensedDepots.UnionWith(package.KeyValues["depotids"].Children.Select(value => value.AsUnsignedInteger()));
            }
        }
        if (packages.Count == 0)
            throw new ContentFailure("NoOwnedLicense");

        var app = await Product(appId);
        var os = OperatingSystem.IsWindows() ? "windows" : OperatingSystem.IsMacOS() ? "macos" : "linux";
        if (!Matches(app["common"]["oslist"].Value, os))
            throw new ContentFailure("PlatformUnsupported");
        var build = app["depots"]["branches"]["public"]["buildid"].AsUnsignedInteger();
        if (build == 0)
            throw new ContentFailure("NoPublicManifest");
        var candidates = new List<(uint DepotId, uint SourceApp, ulong ManifestId)>();
        foreach (var entry in app["depots"].Children)
        {
            if (!uint.TryParse(entry.Name, out var depotId) || depotId == 0 || !MatchesPlatform(entry["config"], os))
                continue;

            // Steam installs common redistributables and their scripts itself. They can write system state.
            if (entry["sharedinstall"].AsBoolean())
                continue;
            if (!licensedDepots.Contains(depotId))
            {
                var dlc = entry["dlcappid"].AsUnsignedInteger(entry["config"]["dlcappid"].AsUnsignedInteger());
                if (dlc == 0 && entry["manifests"]["public"]["gid"].AsUnsignedLong() != 0)
                    throw new ContentFailure("DepotDenied");
                continue;
            }

            var sourceApp = entry["depotfromapp"].AsUnsignedInteger(appId);
            if (sourceApp == 0)
                sourceApp = appId;
            var source = sourceApp == appId ? entry : (await Product(sourceApp))["depots"][entry.Name!];
            var manifestId = source["manifests"]["public"]["gid"].AsUnsignedLong();
            if (manifestId == 0)
                throw new ContentFailure("NoPublicManifest");
            candidates.Add((depotId, sourceApp, manifestId));
        }
        if (candidates.Count == 0)
            throw new ContentFailure("NoAuthorizedDepots");

        var directory = client.GetHandler<SteamUnifiedMessages>()!.CreateService<ContentServerDirectory>();
        var discovered = await directory.GetServersForSteamPipe(
            new CContentServerDirectory_GetServersForSteamPipe_Request { max_servers = 24 }
        ).ToTask().WaitAsync(cancellation);
        if (discovered.Result != EResult.OK)
            throw new ContentFailure("ContentUnavailable");
        foreach (var source in candidates.Select(depot => depot.SourceApp).Distinct())
        {
            var available = discovered.Body.servers.Where(server =>
                (server.https_support is "mandatory" or "optional") && !server.use_as_proxy &&
                (!string.IsNullOrEmpty(server.vhost) || !string.IsNullOrEmpty(server.host)) &&
                (server.allowed_app_ids.Count == 0 || server.allowed_app_ids.Contains(source)))
                .Select(server =>
                {
                    var host = string.IsNullOrEmpty(server.vhost) ? server.host : server.vhost;
                    var authHost = string.IsNullOrEmpty(server.host) ? host : server.host;
                    return new Endpoint((Server)new DnsEndPoint(host, 443), authHost);
                })
                .DistinctBy(endpoint => endpoint.Address.VHost).ToArray();
            if (available.Length == 0)
                throw new ContentFailure("NoSecureContentServer");
            servers[source] = available;
        }

        var depots = new List<Depot>();
        foreach (var (depotId, sourceApp, manifestId) in candidates)
        {
            var key = await apps.GetDepotDecryptionKey(depotId, sourceApp).ToTask().WaitAsync(cancellation);
            if (key.Result != EResult.OK || key.DepotKey.Length != 32)
                throw new ContentFailure("DepotDenied");
            var code = await content.GetManifestRequestCode(depotId, sourceApp, manifestId, "public").WaitAsync(cancellation);
            if (code == 0)
                throw new ContentFailure("ManifestDenied");
            var manifest = await FromCdn(sourceApp, depotId, (server, token) =>
                cdn.DownloadManifestAsync(depotId, manifestId, code, server, key.DepotKey, cdnAuthToken: token));
            if (manifest.DepotID != depotId || manifest.ManifestGID != manifestId || manifest.FilenamesEncrypted)
                throw new ContentFailure("InvalidManifest");
            depots.Add(new Depot(depotId, sourceApp, manifestId, key.DepotKey, manifest));
        }
        return new Plan(build, packages, depots);
    }

    private async Task<KeyValue> Product(uint appId)
    {
        var tokens = await apps.PICSGetAccessTokens([appId], []).ToTask().WaitAsync(cancellation);
        var request = new SteamApps.PICSRequest(appId, tokens.AppTokens.GetValueOrDefault(appId));
        var products = await apps.PICSGetProductInfo([request], []).ToTask().WaitAsync(cancellation);
        if (!products.Complete || products.Failed)
            throw new ContentFailure("ProductUnavailable");
        return (products.Results ?? throw new ContentFailure("ProductUnavailable")).SelectMany(result => result.Apps.Values)
            .FirstOrDefault(result => result.ID == appId)?.KeyValues ?? throw new ContentFailure("ProductUnavailable");
    }

    private static bool Matches(string? list, string value) => string.IsNullOrWhiteSpace(list) ||
        list.Split(',', StringSplitOptions.TrimEntries).Contains(value, StringComparer.OrdinalIgnoreCase);

    private static bool MatchesPlatform(KeyValue config, string os)
    {
        var arch = RuntimeInformation.ProcessArchitecture == Architecture.Arm64 ? "arm64" : "64";
        return Matches(config["oslist"].Value, os) && Matches(config["osarch"].Value, arch)
            && Matches(config["language"].Value, "english") && !config["lowviolence"].AsBoolean();
    }

    private async Task<T> FromCdn<T>(uint appId, uint depotId, Func<Server, string?, Task<T>> download)
    {
        var denied = false;
        var available = servers[appId];
        for (var attempt = 0; attempt < Math.Min(available.Length, 6); attempt++)
        {
            var index = (preferredServer + attempt) % available.Length;
            var endpoint = available[index];
            var server = endpoint.Address;
            var key = (depotId, endpoint.AuthHost);
            var cached = cdnTokens.GetValueOrDefault(key);
            var token = cached?.Expiration > DateTime.UtcNow.AddSeconds(30) ? cached.Token : null;
            try
            {
                T result;
                try
                {
                    result = await download(server, token).WaitAsync(cancellation);
                }
                catch (HttpRequestException error) when (error.StatusCode is HttpStatusCode.Unauthorized or HttpStatusCode.Forbidden)
                {
                    var auth = await content.GetCDNAuthToken(appId, depotId, endpoint.AuthHost).WaitAsync(cancellation);
                    if (auth.Result != EResult.OK || string.IsNullOrEmpty(auth.Token))
                    {
                        denied = true;
                        continue;
                    }
                    cdnTokens[key] = auth;
                    result = await download(server, auth.Token).WaitAsync(cancellation);
                }
                preferredServer = index;
                return result;
            }
            catch (HttpRequestException error)
            {
                denied |= error.StatusCode is HttpStatusCode.Unauthorized or HttpStatusCode.Forbidden;
            }
            catch (TaskCanceledException) when (!cancellation.IsCancellationRequested)
            {
                // The individual content request expired. Retry on another authorized HTTPS endpoint.
            }
        }
        throw new ContentFailure(denied ? "DepotDenied" : "ContentUnavailable");
    }

    internal object Description(Plan plan)
    {
        var files = Files(plan);
        return new
        {
            build = plan.Build, packages = plan.Packages,
            bytes = files.Sum(item => checked((long)item.File.TotalSize)),
            depots = plan.Depots.Select(depot => new
            {
                id = depot.Id, manifest = depot.ManifestId.ToString(CultureInfo.InvariantCulture),
            }),
        };
    }

    internal async Task<string> Download(Plan plan, string work, string? previous, Action<long, long> report)
    {
        work = Path.GetFullPath(work);
        RequireOrdinary(work, directory: true);
        using var lease = AcquireLease(work);
        var files = Files(plan);
        var total = files.Sum(item => checked((long)item.File.TotalSize));
        var identity = string.Join("/", plan.Depots.OrderBy(depot => depot.Id).Select(depot => $"{depot.Id}:{depot.ManifestId}"));
        var generation = Convert.ToHexString(SHA256.HashData(System.Text.Encoding.UTF8.GetBytes(identity))).ToLowerInvariant();
        var payload = Path.Combine(work, generation);
        EnsureDirectory(payload);
        var scratch = Path.Combine(work, "scratch");
        EnsureDirectory(scratch);
        var assembled = Path.Combine(scratch, "assembling");
        RemoveScratchFile(assembled);

        var pending = new List<(Item Item, string Destination)>();
        long verified = 0;
        foreach (var item in files)
        {
            cancellation.ThrowIfCancellationRequested();
            var destination = Resolve(payload, item.Name);
            if (await MatchesFile(destination, item.File))
                verified += (long)item.File.TotalSize;
            else
                pending.Add((item, destination));
        }
        // Scratch holds only one assembled file. Retained chunks allow resuming that file.
        var largest = pending.Count == 0 ? 0 : pending.Max(entry => (long)entry.Item.File.TotalSize);
        if (AvailableBytes(work) < checked(total - verified + largest))
            throw new ContentFailure("DiskSpace");

        long transferred = verified;
        report(transferred, total);
        var clock = Stopwatch.StartNew();
        foreach (var (item, destination) in pending)
        {
            cancellation.ThrowIfCancellationRequested();
            DirectoryChain(payload, Path.GetDirectoryName(destination)!);
            var old = previous is null ? null : Resolve(previous, item.Name);
            if (old is not null && await ReuseFile(old, assembled, item.File))
            {
                transferred += (long)item.File.TotalSize;
            }
            else
            {
                var chunks = Path.Combine(scratch, "chunks");
                EnsureDirectory(chunks);
                var used = new HashSet<string>(StringComparer.Ordinal);
                await using (var stream = new FileStream(assembled, FileMode.CreateNew, FileAccess.Write, FileShare.None))
                {
                    foreach (var chunk in item.File.Chunks.OrderBy(chunk => chunk.Offset))
                    {
                        cancellation.ThrowIfCancellationRequested();
                        if (chunk.Offset != (ulong)stream.Position || chunk.UncompressedLength == 0 ||
                            chunk.UncompressedLength > 16 * 1024 * 1024 ||
                            chunk.Offset + chunk.UncompressedLength > item.File.TotalSize || chunk.ChunkID?.Length != 20)
                            throw new ContentFailure("InvalidManifest");
                        var cached = Path.Combine(chunks, Convert.ToHexString(chunk.ChunkID));
                        var buffer = new byte[checked((int)chunk.UncompressedLength)];
                        if (!await ReadCachedChunk(cached, chunk, buffer))
                        {
                            var written = await FromCdn(item.Depot.AppId, item.Depot.Id, (server, token) =>
                                cdn.DownloadDepotChunkAsync(item.Depot.Id, chunk, server, buffer, item.Depot.Key, cdnAuthToken: token));
                            if (written != buffer.Length || Adler(buffer) != chunk.Checksum)
                                throw new ContentFailure("Integrity");
                            var temp = Path.Combine(scratch, "chunk-part");
                            RemoveScratchFile(temp);
                            await using (var fresh = new FileStream(temp, FileMode.CreateNew, FileAccess.Write, FileShare.None))
                            {
                                await fresh.WriteAsync(buffer, cancellation);
                                fresh.Flush(flushToDisk: true);
                            }
                            File.Move(temp, cached, overwrite: true);
                        }
                        used.Add(cached);
                        await stream.WriteAsync(buffer, cancellation);
                        transferred += buffer.Length;
                        if (clock.ElapsedMilliseconds >= 300)
                        {
                            report(transferred, total);
                            clock.Restart();
                        }
                    }
                    stream.Flush(flushToDisk: true);
                }
                try
                {
                    await Verify(assembled, item.File);
                }
                catch (ContentFailure failure) when (failure.Code == "Integrity")
                {
                    foreach (var cached in used)
                        File.Delete(cached);
                    throw;
                }
                foreach (var cached in used)
                    File.Delete(cached);
            }
            if (!OperatingSystem.IsWindows() && item.File.Flags.HasFlag(EDepotFileFlag.Executable))
                File.SetUnixFileMode(assembled, File.GetUnixFileMode(assembled) | UnixFileMode.UserExecute |
                    UnixFileMode.GroupExecute | UnixFileMode.OtherExecute);
            File.Move(assembled, destination, overwrite: true);
        }
        // A resumed payload must contain exactly the manifest files; never commit injected artifacts.
        var expected = files.Select(item => Resolve(payload, item.Name)).Select(path => path.Normalize()).ToHashSet(StringComparer.Ordinal);
        CheckPayload(payload, expected);
        if (expected.Count != 0)
            throw new ContentFailure("Integrity");
        report(total, total);
        return generation;
    }

    private void CheckPayload(string path, HashSet<string> expected)
    {
        RequireOrdinary(path, directory: true);
        foreach (var entry in Directory.EnumerateFileSystemEntries(path))
        {
            cancellation.ThrowIfCancellationRequested();
            var attributes = File.GetAttributes(entry);
            var directory = attributes.HasFlag(FileAttributes.Directory);
            RequireOrdinary(entry, directory);
            if (directory)
                CheckPayload(entry, expected);
            else if (!expected.Remove(entry.Normalize()))
                throw new ContentFailure("UnexpectedFiles");
        }
    }

    private static List<Item> Files(Plan plan)
    {
        var files = new Dictionary<string, Item>(StringComparer.OrdinalIgnoreCase);
        var folders = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        foreach (var depot in plan.Depots)
        {
            foreach (var file in depot.Manifest.Files ?? throw new ContentFailure("InvalidManifest"))
            {
                if (file.Flags.HasFlag(EDepotFileFlag.Symlink) || !string.IsNullOrEmpty(file.LinkTarget))
                    throw new ContentFailure("UnsupportedFiles");
                var name = Normalize(file.FileName);
                if (file.Flags.HasFlag(EDepotFileFlag.Directory))
                    continue;
                if (file.FileHash.Length != 20 || file.TotalSize > long.MaxValue)
                    throw new ContentFailure("InvalidManifest");
                if (files.TryGetValue(name, out var previous))
                {
                    if (!previous.File.FileHash.AsSpan().SequenceEqual(file.FileHash) || previous.Name != name)
                        throw new ContentFailure("OverlappingDepots");
                    continue;
                }
                for (var parent = Path.GetDirectoryName(name); !string.IsNullOrEmpty(parent); parent = Path.GetDirectoryName(parent))
                {
                    if (files.ContainsKey(parent) || folders.TryGetValue(parent, out var original) && original != parent)
                        throw new ContentFailure("OverlappingDepots");
                    folders[parent] = parent;
                }
                if (folders.ContainsKey(name))
                    throw new ContentFailure("OverlappingDepots");
                files.Add(name, new Item(depot, file, name));
            }
        }
        if (files.Count == 0)
            throw new ContentFailure("InvalidManifest");
        return files.Values.ToList();
    }

    internal static string Normalize(string raw)
    {
        var parts = raw.Replace('\\', '/').Normalize().Split('/');
        foreach (var part in parts)
        {
            if (part.Length == 0 || part is "." or ".." || part.EndsWith('.') || part.EndsWith(' ') ||
                part.Any(c => c < 32 || "<>:\"|?*".Contains(c)))
                throw new ContentFailure("UnsafePaths");
            var device = part.Split('.')[0].ToUpperInvariant();
            if (device is "CON" or "PRN" or "AUX" or "NUL" or "CONIN$" or "CONOUT$" ||
                device.Length == 4 && (device.StartsWith("COM") || device.StartsWith("LPT")) &&
                "123456789¹²³".Contains(device[3]))
                throw new ContentFailure("UnsafePaths");
        }
        return Path.Combine(parts);
    }

    private static string Resolve(string root, string name)
    {
        var path = root;
        foreach (var component in name.Split(Path.DirectorySeparatorChar))
        {
            if (path != root && Directory.Exists(path))
                RequireOrdinary(path, directory: true);
            path = Path.Combine(path, component);
        }
        return path;
    }

    private static void DirectoryChain(string root, string directory)
    {
        var current = root;
        var relative = Path.GetRelativePath(root, directory);
        if (relative == ".")
            return;
        foreach (var component in relative.Split(Path.DirectorySeparatorChar))
        {
            current = Path.Combine(current, component);
            EnsureDirectory(current);
        }
    }

    private static void EnsureDirectory(string path)
    {
        Directory.CreateDirectory(path);
        RequireOrdinary(path, directory: true);
    }

    private static FileStream AcquireLease(string work)
    {
        var path = Path.Combine(work, ".download.lock");
        RequireOrdinary(path, directory: false);
        try
        {
            return new FileStream(path, FileMode.Open, FileAccess.ReadWrite, FileShare.None);
        }
        catch (IOException)
        {
            throw new ContentFailure("DownloadBusy");
        }
    }

    private static void RequireOrdinary(string path, bool directory)
    {
        var attributes = File.GetAttributes(path);
        if (attributes.HasFlag(FileAttributes.ReparsePoint) || attributes.HasFlag(FileAttributes.Device) ||
            attributes.HasFlag(FileAttributes.Directory) != directory)
            throw new ContentFailure("UnsafePaths");
    }

    private static void RemoveScratchFile(string path)
    {
        if (File.Exists(path))
        {
            RequireOrdinary(path, directory: false);
            File.Delete(path);
        }
    }

    private async Task<bool> ReuseFile(string source, string destination, DepotManifest.FileData file)
    {
        try
        {
            if (!await MatchesFile(source, file))
                return false;
            await using (var original = File.OpenRead(source))
            await using (var copy = new FileStream(destination, FileMode.CreateNew, FileAccess.Write, FileShare.None))
            {
                await original.CopyToAsync(copy, cancellation);
                copy.Flush(flushToDisk: true);
            }
            await Verify(destination, file);
            return true;
        }
        catch (IOException)
        {
            RemoveScratchFile(destination);
            return false;
        }
        catch (ContentFailure failure) when (failure.Code == "Integrity")
        {
            RemoveScratchFile(destination);
            return false;
        }
    }

    private async Task<bool> MatchesFile(string path, DepotManifest.FileData file)
    {
        if (!File.Exists(path))
            return false;
        RequireOrdinary(path, directory: false);
        await using var stream = File.OpenRead(path);
        return (ulong)stream.Length == file.TotalSize &&
            (await SHA1.HashDataAsync(stream, cancellation)).AsSpan().SequenceEqual(file.FileHash);
    }

    private async Task Verify(string path, DepotManifest.FileData file)
    {
        if (!await MatchesFile(path, file))
            throw new ContentFailure("Integrity");
    }

    private async Task<bool> ReadCachedChunk(string path, DepotManifest.ChunkData chunk, byte[] bytes)
    {
        if (!File.Exists(path))
            return false;
        RequireOrdinary(path, directory: false);
        await using var stream = File.OpenRead(path);
        if (stream.Length != bytes.Length)
            return false;
        await stream.ReadExactlyAsync(bytes, cancellation);
        return Adler(bytes) == chunk.Checksum;
    }

    private static uint Adler(byte[] bytes)
    {
        // SteamPipe's Adler32 starts both accumulators at zero.
        uint a = 0, b = 0;
        foreach (var value in bytes)
        {
            a = (a + value) % 65521;
            b = (b + a) % 65521;
        }
        return a | (b << 16);
    }

    private static long AvailableBytes(string path)
    {
        if (OperatingSystem.IsWindows())
        {
            if (!GetDiskFreeSpaceEx(path, out var available, out _, out _))
                throw new ContentFailure("DiskSpaceUnavailable");
            return (long)Math.Min(available, long.MaxValue);
        }
        var drive = DriveInfo.GetDrives().Where(drive => drive.IsReady &&
            (path == drive.Name || path.StartsWith(Path.EndsInDirectorySeparator(drive.Name) ? drive.Name : drive.Name + "/", StringComparison.Ordinal)))
            .MaxBy(drive => drive.Name.Length);
        return drive?.AvailableFreeSpace ?? throw new ContentFailure("DiskSpaceUnavailable");
    }

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, EntryPoint = "GetDiskFreeSpaceExW", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool GetDiskFreeSpaceEx(string path, out ulong available, out ulong total, out ulong free);

    public void Dispose() => cdn.Dispose();
}
