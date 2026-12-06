// GameAtlas telemetry for Hollow Knight: Silksong (BepInEx 5 plugin).
//
// About 5 times a second (and at once on a scene change) it writes a small JSON file with the scene, Hornet's
// position and facing, the save slot and the scene's tilemap size. GameAtlas's `silksong` collector turns that
// into a position on the map (the game's own compass formula) and reads the save for what is done.
//
// Output: $GAMEATLAS_TELEMETRY if set, else ~/.local/share/gameatlas/telemetry/silksong.json (from HOME on the native
// Linux build; the Windows build under Proton goes through Z:\ and HOME or Wine's WINEHOMEDIR), else
// silksong-gameatlas.json next to the game. Written to a temporary file and moved over the old one, so GameAtlas
// never reads half a file.

using System;
using System.Globalization;
using System.IO;
using BepInEx;
using UnityEngine;

namespace GameAtlas
{
    [BepInPlugin("io.github.xenovorx.gameatlas.silksong", "GameAtlas telemetry", "0.1.1")]
    public class GameAtlasTelemetry : BaseUnityPlugin
    {
        const float Interval = 0.2f;
        const string Suffix = ".local/share/gameatlas/telemetry/silksong.json";

        string outPath;
        string tmpPath;
        float next;
        string lastScene;
        bool warned;

        static string DefaultPath()
        {
            string env = Environment.GetEnvironmentVariable("GAMEATLAS_TELEMETRY");
            if (!string.IsNullOrEmpty(env)) return env;
            bool windows = Path.DirectorySeparatorChar == '\\';
            string home = Environment.GetEnvironmentVariable("HOME");
            if (!string.IsNullOrEmpty(home) && home.StartsWith("/"))
                return windows ? "Z:" + (home + "/" + Suffix).Replace('/', '\\') : home + "/" + Suffix;
            // Proton doesn't pass HOME; Wine's WINEHOMEDIR looks like \??\Z:\home\me.
            string wine = Environment.GetEnvironmentVariable("WINEHOMEDIR");
            if (!string.IsNullOrEmpty(wine))
            {
                int z = wine.IndexOf(":\\", StringComparison.Ordinal);
                if (z > 0) return wine.Substring(z - 1) + "\\" + Suffix.Replace('/', '\\');
            }
            return Path.Combine(Path.GetDirectoryName(Application.dataPath) ?? ".", "silksong-gameatlas.json");
        }

        void Awake()
        {
            outPath = DefaultPath();
            tmpPath = outPath + ".tmp";
            try { Directory.CreateDirectory(Path.GetDirectoryName(outPath)); }
            catch (Exception e) { Logger.LogWarning("can't create the folder of " + outPath + ": " + e.Message); }
            Logger.LogInfo("writing " + outPath + " every " + (int)(Interval * 1000) + " ms");
        }

        static string Num(float v)
        {
            return v.ToString("0.###", CultureInfo.InvariantCulture);
        }

        static bool IsFinite(float v)
        {
            return !float.IsNaN(v) && !float.IsInfinity(v);
        }

        static string Str(string s)
        {
            return "\"" + (s ?? "").Replace("\\", "\\\\").Replace("\"", "\\\"") + "\"";
        }

        void Update()
        {
            GameManager gm = GameManager.instance;
            HeroController hero = HeroController.instance;
            if (gm == null || hero == null) return;
            string scene = gm.sceneName;
            if (string.IsNullOrEmpty(scene)) return;
            bool sceneChanged = scene != lastScene;
            if (!sceneChanged && Time.unscaledTime < next) return;
            next = Time.unscaledTime + Interval;
            lastScene = scene;
            try
            {
                Vector3 p = hero.transform.position;
                // Mid scene change the position can be NaN or infinite, which isn't JSON: skip that sample.
                if (!IsFinite(p.x) || !IsFinite(p.y)) return;
                long ts = (long)(DateTime.UtcNow - new DateTime(1970, 1, 1, 0, 0, 0, DateTimeKind.Utc)).TotalMilliseconds;
                string tilemap = "";
                if (gm.tilemap != null && gm.tilemap.width > 0)
                    tilemap = ",\"tilemap\":[" + gm.tilemap.width + "," + gm.tilemap.height + "]";
                string json = "{\"game\":\"silksong\",\"scene\":" + Str(scene)
                    + ",\"x\":" + Num(p.x) + ",\"y\":" + Num(p.y)
                    + ",\"facing_right\":" + (hero.cState.facingRight ? "true" : "false")
                    + (gm.profileID > 0 ? ",\"slot\":" + gm.profileID : "") // 0 = the title menu: no save
                    + tilemap
                    + ",\"ts_ms\":" + ts + "}";
                File.WriteAllText(tmpPath, json);
                if (!File.Exists(outPath)) File.Move(tmpPath, outPath);
                else
                {
                    // Wine/Proton can refuse the atomic replace while GameAtlas reads the file (IOException or
                    // UnauthorizedAccessException): copy over it instead, and the next sample tries again.
                    try { File.Replace(tmpPath, outPath, null); }
                    catch (Exception e) when (e is IOException || e is UnauthorizedAccessException)
                    {
                        File.Copy(tmpPath, outPath, true);
                    }
                }
                warned = false;
            }
            catch (Exception e)
            {
                // Logged once until a write works again (BepInEx issue #1385: heavy logging on Unity 6 can crash).
                if (!warned) Logger.LogWarning("write failed: " + e.Message);
                warned = true;
            }
        }
    }
}
