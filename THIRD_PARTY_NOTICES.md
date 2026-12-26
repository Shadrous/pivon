# Third-party notices

Pivon is licensed under [Apache 2.0](LICENSE-APACHE). The parts below belong to others and keep their own licenses.

## Strata

Pivon can download and run [Strata](https://github.com/Niko1221/Strata), an inference engine by Niko1221 and the Strata contributors, after you confirm it in Setup. Pivon installs Strata's own release packages unchanged. Strata supports only a few models; Pivon offers it for Inkling 2 Mini.

```text
MIT License

Copyright (c) 2026 Niko1221 and the Strata contributors

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

Strata includes parts of [llama.cpp / ggml](https://github.com/ggml-org/llama.cpp) (MIT) and DFlash 2 drafter code adapted from tjm8874's implementation (MIT, Copyright (c) 2026 Jesús Gulfo). The license files inside its packages list every component.

## Inkling 2 Mini for Strata

Model files are downloaded from Hugging Face and are not part of Pivon. Their own terms apply.

- [Inkling 2 Mini](https://huggingface.co/strata-engine/Inkling-2-Mini-Strata) by Thinking Machines, packaged for Strata by the Strata project: Apache 2.0, and Thinking Machines' Model Acceptable Use Policy.
- [DFlash 2 drafter](https://huggingface.co/strata-engine/Inkling-2-Mini-DFlash2) by incoai, packaged by the Strata project: Apache 2.0.
