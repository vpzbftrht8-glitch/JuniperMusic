#include "stretch.h"
#include "signalsmith-stretch.h"
#include <cmath>
#include <vector>

extern "C" void stretch_map(const float *in, int inFrames, const double *map, int points,
                            int block, float *out, int outFrames, float rate) {
    signalsmith::stretch::SignalsmithStretch<float> s(1);
    s.presetDefault(2, rate);
    const int start = (int)std::llround(map[0]);
    const double first = (map[1] - map[0]) / block;
    const int seek = s.outputSeekLength((float)first);
    const int pad = seek + s.inputLatency() + (int)(rate * 4);
    std::vector<float> l(inFrames + pad, 0.f), r(inFrames + pad, 0.f);
    for (int i = 0; i < inFrames; ++i) { l[i] = in[2 * i]; r[i] = in[2 * i + 1]; }
    int pos = start < 0 ? 0 : start;
    float *ip[2] = {l.data() + pos, r.data() + pos};
    s.outputSeek(ip, seek);
    long consumed = pos + seek;
    const long ahead = consumed - start; /* input stays this far ahead of the map */
    std::vector<float> ol(block), orr(block);
    float *op[2] = {ol.data(), orr.data()};
    int done = 0;
    for (int k = 1; done < outFrames; ++k) {
        double target = k < points ? map[k] : map[points - 1] + (map[points - 1] - map[points - 2]) * (k - points + 1);
        int n = (int)(std::llround(target) + ahead - consumed);
        if (n < 0) n = 0;
        if (consumed + n > (long)l.size()) n = (int)((long)l.size() - consumed);
        ip[0] = l.data() + consumed;
        ip[1] = r.data() + consumed;
        s.process(ip, n, op, block);
        consumed += n;
        for (int i = 0; i < block && done < outFrames; ++i, ++done) {
            out[2 * done] = ol[i];
            out[2 * done + 1] = orr[i];
        }
    }
}
