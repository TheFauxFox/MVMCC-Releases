// 1.21 to 26.2, one server jar per protocol, pinned by Mojang's own hash. Their packet
// ids come from each server's data generator.
import type { LegacyVersion } from "./legacy-versions.ts";

const jar = (version: string, protocol: number, releases: string[], sha1: string): LegacyVersion => ({
  version,
  protocol,
  releases,
  data: "",
  sha1,
  url: `https://piston-data.mojang.com/v1/objects/${sha1}/server.jar`,
});

export const MODERN: LegacyVersion[] = [
  jar("1.21.1", 767, ["1.21", "1.21.1"], "59353fb40c36d304f2035d51e7d6e6baa98dc05c"),
  jar("1.21.3", 768, ["1.21.2", "1.21.3"], "45810d238246d90e811d896f87b14695b7fb6839"),
  jar("1.21.4", 769, ["1.21.4"], "4707d00eb834b446575d89a61a11b5d548d8c001"),
  jar("1.21.5", 770, ["1.21.5"], "e6ec2f64e6080b9b5d9b471b291c33cc7f509733"),
  jar("1.21.6", 771, ["1.21.6"], "6e64dcabba3c01a7271b4fa6bd898483b794c59b"),
  jar("1.21.8", 772, ["1.21.7", "1.21.8"], "6bce4ef400e4efaa63a13d5e6f6b500be969ef81"),
  jar("1.21.10", 773, ["1.21.9", "1.21.10"], "95495a7f485eedd84ce928cef5e223b757d2f764"),
  jar("1.21.11", 774, ["1.21.11"], "64bb6d763bed0a9f1d632ec347938594144943ed"),
  jar("26.1.2", 775, ["26.1", "26.1.1", "26.1.2"], "97ccd4c0ed3f81bbb7bfacddd1090b0c56f9bc51"),
  jar("26.2", 776, ["26.2"], "823e2250d24b3ddac457a60c92a6a941943fcd6a"),
];

/** 1.20.2 to 1.20.6 can't report their packet ids: `legacy-data` converts a table. */
export const TABLED: LegacyVersion[] = [
  {
    version: "1.20.2",
    protocol: 764,
    releases: ["1.20.2"],
    data: "1.20.2",
    sha1: "5b868151bd02b41319f54c8d4061b8cae84e665c",
    url: "https://piston-data.mojang.com/v1/objects/5b868151bd02b41319f54c8d4061b8cae84e665c/server.jar",
  },
  {
    version: "1.20.4",
    protocol: 765,
    releases: ["1.20.3", "1.20.4"],
    data: "1.20.3",
    sha1: "8dd1a28015f51b1803213892b50b7b4fc76e594d",
    url: "https://piston-data.mojang.com/v1/objects/8dd1a28015f51b1803213892b50b7b4fc76e594d/server.jar",
  },
  {
    version: "1.20.6",
    protocol: 766,
    releases: ["1.20.5", "1.20.6"],
    data: "1.20.5",
    sha1: "145ff0858209bcfc164859ba735d4199aafa1eea",
    url: "https://piston-data.mojang.com/v1/objects/145ff0858209bcfc164859ba735d4199aafa1eea/server.jar",
  },
];
