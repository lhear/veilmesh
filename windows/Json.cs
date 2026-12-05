#if NET
using System.Text.Json;
#else
using System.Web.Script.Serialization;
#endif

namespace Veilmesh.Desktop
{
    internal static class Json
    {
        internal static string Serialize(object value)
        {
#if NET
            return JsonSerializer.Serialize(value);
#else
            return new JavaScriptSerializer().Serialize(value);
#endif
        }

        internal static T Deserialize<T>(string value)
        {
#if NET
            return JsonSerializer.Deserialize<T>(value);
#else
            return new JavaScriptSerializer().Deserialize<T>(value);
#endif
        }
    }
}
