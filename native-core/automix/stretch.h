#ifdef __cplusplus
extern "C" {
#endif
/* Renders interleaved stereo input along a time map: map[k] is the input frame that
   belongs to output frame k*block. */
void stretch_map(const float *in, int inFrames, const double *map, int points, int block,
                 float *out, int outFrames, float rate);
#ifdef __cplusplus
}
#endif
